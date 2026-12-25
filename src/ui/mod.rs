//! The interactive editor and viewer. The scene document is edited in place
//! (outliner and inspector on the left), rendered on a background thread
//! (settings on the right), with the machine's load at the bottom.
//!
//! In the view: left click selects, left drag on a movable object picks it up
//! (it drops with physics), left drag elsewhere looks around, right drag pans,
//! the wheel moves forward and back, WASD flies. Shift or Ctrl + click takes
//! one more (several.rs, arrange.rs: what is done to several at once).

pub(crate) mod actions;
mod arrange;
mod browser;
pub mod doc;
mod emitter;
mod config;
mod fresh;
mod game;
mod hud;
mod icons;
mod looks;
mod palette;
mod record;
mod recover;
mod help;
mod history;
mod inspector;
mod library;
mod materials;
mod measure;
mod motion;
mod pace;
mod panel;
mod perf;
pub mod physics;
mod previews;
mod check;
mod control;
mod display;
mod format;
mod look;
mod place;
mod remote;
mod shove;
mod solid;
pub mod sound;
mod render_thread;
pub mod schema;
mod script;
mod several;
mod style;
mod thumbs;
mod toasts;
pub(crate) mod words;

use crate::camera::Camera;
use crate::math::{Mat3, Vec3};
use crate::render::{FrameStats, ObjCost, View, Waves, pick_ray, weather::Clock};
use crate::scene::{Scene, TerrainCache};
use crate::settings::{Mode, MotionRate, Settings};
use actions::Act;
use icons::Icon;
use browser::FileDialog;
use doc::{Doc, Place, Selection};
use eframe::egui;
use materials::Library;
use perf::Perf;
use physics::Body;
use render_thread::{Job, RenderThread};
use several::{Fixed, Frame, Grip};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Instant, SystemTime};

/// When the viewer started, for the startup times it logs.
static STARTED: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();

/// Milliseconds since the viewer started.
/// The number of the scene the viewer opens with (each compile after it
/// has the next): the render device is handed that scene under it before
/// the app exists (render_thread::first_scene).
const FIRST_SCENE: u64 = 1;

pub(crate) fn since_start() -> u128 {
    STARTED.get().map_or(0, |t| t.elapsed().as_millis())
}

/// The viewer on the scene at `path`; `browse`: with the scene browser over
/// it (no scene was named).
pub fn run(path: PathBuf, browse: bool) -> Result<(), String> {
    STARTED.get_or_init(Instant::now);
    let (config, config_error) = config::Config::load();
    // the renderer may use a share of the cores (90% unless the preferences
    // say otherwise); the rest keeps the UI and the compositor smooth
    let cores = std::thread::available_parallelism().map_or(4, |n| n.get());
    let _ = rayon::ThreadPoolBuilder::new()
        .num_threads(((cores as f32 * config.cpu_share.clamp(0.1, 1.0)).round() as usize).max(1))
        .thread_name(|i| format!("trace {i}"))
        .build_global();
    crate::scene::flame::threads();
    // (the cycle counter's rate, measured over 20 ms off the interface's
    // thread: the heat map's and the inspector's costs ask for it)
    std::thread::spawn(crate::render::ticks_per_us);
    // (the render device, made while the window is)
    render_thread::warm();
    display::ask(None);
    // (parts of kept edits that a write cut short left long ago: gone)
    std::thread::spawn(|| recover::prune(&recover::dir(), recover::KEEP));
    // (`ray` alone, typed in a folder that is not its own: from there on it
    // is as if started in its own, with the scenes and the material library.
    // It ended with "saves/showcase.json: No such file or directory")
    if browse
        && !path.exists()
        && let Some(home) = fresh::home()
    {
        let _ = std::env::set_current_dir(home);
    }
    // the window on Vulkan (probing GL as well took 70 ms at start); where
    // that cannot open a window, again with GL
    match launch(&path, browse, wgpu::Backends::PRIMARY, &config, config_error.clone()) {
        Err(e) if !e.contains("ray:") && wgpu::Backends::from_env().is_none() => {
            eprintln!("ray: {e}; trying again with OpenGL as well");
            launch(&path, browse, wgpu::Backends::PRIMARY | wgpu::Backends::GL, &config, config_error)
        }
        r => r,
    }
}

/// Flames being drawn in full on a thread while their drafts show.
struct FullFlames {
    /// each as it is done: the key the compile cache knows it by and its
    /// grid, or none where it could not be drawn
    rx: std::sync::mpsc::Receiver<(String, Option<Arc<crate::scene::flame::FlameGrid>>)>,
    /// the flames asked of it (their keys); those that have come; and of
    /// them, those that could not be drawn
    asked: Vec<String>,
    got: Vec<String>,
    failed: Vec<String>,
    /// set when they are wanted no more: the thread gives up the one in
    /// hand and ends
    stop: Arc<std::sync::atomic::AtomicBool>,
    /// when it began (the status bar says so once it takes a moment)
    since: Instant,
}

impl FullFlames {
    /// Draws `flames` in full, one after another, and wakes the window
    /// when it is through (`ctx`; where there is none yet, as the viewer
    /// starts, the window looks every few frames while there are any).
    fn draw(flames: Vec<(String, crate::scene::flame::FlameSpec)>, ctx: Option<egui::Context>) -> Self {
        use std::sync::atomic::{AtomicBool, Ordering};
        let (tx, rx) = std::sync::mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let asked = flames.iter().map(|(key, _)| key.clone()).collect();
        let stopped = stop.clone();
        // (tests: says when a flame is given up, and how long it had been at)
        let tell = std::env::var_os("RAY_TEST_SLIDE").is_some();
        // (no thread to be had: the channel ends with nothing in it, and
        // the flames are drawn where the scene is compiled)
        let _ = std::thread::Builder::new().name("flames".into()).spawn(move || {
            for (key, spec) in flames {
                let began = Instant::now();
                let Some(made) = crate::scene::flame::build_aside(&spec, &stopped) else {
                    if tell {
                        eprintln!("test: a flame being drawn in full given up after {} ms", began.elapsed().as_millis());
                    }
                    return;
                };
                if tx.send((key, made.ok().map(Arc::new))).is_err() || stopped.load(Ordering::Relaxed) {
                    return;
                }
            }
            drop(tx);
            if let Some(ctx) = ctx {
                ctx.request_repaint();
            }
        });
        FullFlames { rx, asked, got: Vec::new(), failed: Vec::new(), stop, since: Instant::now() }
    }
}

impl FullFlames {
    /// What it has drawn so far, into the compile `cache`; with `wait`,
    /// what it goes on to draw too, for as long as that says so. Whether
    /// it is through, and then the flames it could not draw (or ended
    /// without). They are told of only then: the others are in the cache
    /// by that time, and compiling the scene in full to say why draws no
    /// flame the thread is still to draw. (Told of at once, a flame that
    /// cannot be drawn, listed first, had the flames scene's others drawn
    /// where the scene is compiled, beside the thread drawing them: the
    /// window stood for 972 ms.)
    fn take(&mut self, cache: &mut TerrainCache, wait: Option<&dyn Fn() -> bool>) -> (bool, Vec<String>) {
        use std::sync::mpsc::{RecvTimeoutError, TryRecvError};
        let ended = loop {
            let got = match wait {
                None => self.rx.try_recv(),
                Some(go_on) => loop {
                    match self.rx.recv_timeout(std::time::Duration::from_millis(5)) {
                        Ok(made) => break Ok(made),
                        Err(RecvTimeoutError::Disconnected) => break Err(TryRecvError::Disconnected),
                        Err(RecvTimeoutError::Timeout) if go_on() => {}
                        Err(RecvTimeoutError::Timeout) => break Err(TryRecvError::Empty),
                    }
                },
            };
            match got {
                Ok((key, grid)) => {
                    self.got.push(key.clone());
                    match grid {
                        Some(grid) => cache.put_flame(key, grid),
                        None => self.failed.push(key),
                    }
                }
                Err(TryRecvError::Empty) => break false,
                Err(TryRecvError::Disconnected) => break true,
            }
        };
        if !ended {
            return (false, Vec::new());
        }
        let mut failed = std::mem::take(&mut self.failed);
        failed.extend(self.asked.iter().filter(|key| !self.got.contains(key)).cloned());
        (true, failed)
    }
}

impl Drop for FullFlames {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

/// A scene as the viewer opens with it: its document, compiled, the cache
/// it was compiled with and its render settings; and its flames, where
/// they show as quick drafts, being drawn in full.
type Compiled = (serde_json::Value, Arc<Scene>, TerrainCache, Settings, Option<FullFlames>);

/// Opens the window on `backends` (the scene loaded afresh for it).
fn launch(path: &std::path::Path, browse: bool, backends: wgpu::Backends, config: &config::Config, config_error: Option<String>) -> Result<(), String> {
    let config = config.clone();
    // (no scene named and none of ray's own to be found: a new one)
    let none = browse && !path.exists();
    let new = fresh::path(&fresh::folder(std::path::Path::new("")));
    let path = if none { new.as_path() } else { path };
    // (its time is read before it is: written meanwhile, it is seen to be
    // another than the one that shows)
    let read_at = mtime(path);
    let (mut v, moment) = if none { (fresh::scene(), None) } else { crate::scene::read_doc(path).map_err(|e| format!("ray: {}: {e}", path.display()))? };
    crate::scene::json::migrate(&mut v);
    // (a screenshot: the file it came from is the one edited)
    let shot = moment.as_ref().map(|m| (path.to_path_buf(), m.clone()));
    let (path, its_file) = moment.as_ref().map_or_else(|| (path.to_path_buf(), !none), |m| still_home(path, m, &v));
    let read_at = if moment.is_some() { mtime(&path) } else { read_at };
    // the scene is compiled while the window is made, on a thread of its
    // own: most compile in a few milliseconds, but a scene of fractal
    // flames takes half a second (and the bonsai's surfaces 60 ms), which
    // the window then waited for before it was begun. (The file is read
    // above, so one that is not there or is not a scene says so before any
    // window; a scene that reads but does not compile says so as the
    // window comes up, and the viewer ends there.)
    let window_up = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let compiled = {
        let at = path.clone();
        let (drafts, up) = (config.draft_flames, window_up.clone());
        std::thread::Builder::new().name("compile".into()).spawn(move || -> Result<Compiled, String> {
            let mut cache = TerrainCache::default();
            let fail = |e: String| format!("ray: {}: {e}", at.display());
            // Its flames are drawn in full while the window is made, as
            // the rest is compiled; a window that is up before they are
            // done does not wait for them (one flame of 300 million points:
            // 0.8 s of an empty window) but opens with quick drafts, and
            // the flames come as they are done. So, where the preferences
            // have drafts: which flames there are is found first, nothing
            // drawn; they are drawn in full aside; and drafts are drawn
            // only when the window is there first
            let (scene, full) = if !drafts {
                (Scene::from_value(&v, &mut cache).map_err(fail)?, None)
            } else {
                let which = Scene::from_value_least(&v, &mut cache).map_err(fail)?;
                if which.drafted.is_empty() {
                    (which, None)
                } else {
                    // (no window to wake yet: it looks while flames are being drawn)
                    let mut full = FullFlames::draw(which.drafted.clone(), None);
                    let no_window: &dyn Fn() -> bool = &|| !up.load(std::sync::atomic::Ordering::Relaxed);
                    if full.take(&mut cache, Some(no_window)).0 {
                        // (through before the window: in full, as if nothing
                        // had been put off; one that could not be drawn is
                        // drawn here, and says why)
                        (Scene::from_value(&v, &mut cache).map_err(fail)?, None)
                    } else {
                        (Scene::from_value_draft(&v, &mut cache).map_err(fail)?, Some(full))
                    }
                }
            };
            let scene = Arc::new(scene);
            let settings = crate::initial_settings(&scene, None).map_err(|e| format!("ray: {e}"))?;
            // (the render device takes the scene up as soon as it is made,
            // while the window is: FIRST_SCENE is the number the app gives
            // it. Not one set to the CPU alone: nothing of it is to go to
            // the GPU)
            if settings.device != crate::settings::Device::Cpu {
                render_thread::first_scene(scene.clone(), FIRST_SCENE, settings);
            }
            Ok((v, scene, cache, settings, full))
        })
    }
    .map_err(|e| format!("ray: {e}"))?;
    // (the app id names the window to the desktop, which finds ray.desktop by
    // it: tools/install-desktop.sh; without one GNOME calls it "Unknown")
    // RAY_TEST_WINDOW=WxH: the window's size (tests: a 4K monitor's worth)
    let size = std::env::var("RAY_TEST_WINDOW").ok().and_then(|v| v.split_once('x').and_then(|(w, h)| Some([w.trim().parse().ok()?, h.trim().parse().ok()?]))).unwrap_or([1700.0, 1000.0]);
    let mut viewport = egui::ViewportBuilder::default().with_title("ray").with_app_id("ray").with_inner_size(size);
    if let Some(icon) = icon() {
        viewport = viewport.with_icon(icon);
    }
    let options = eframe::NativeOptions {
        viewport,
        renderer: eframe::Renderer::Wgpu,
        // frame times should show the renderer's cost, not the display's refresh
        vsync: false,
        wgpu_options: window_device(backends),
        ..Default::default()
    };
    eframe::run_native(
        "ray",
        options,
        Box::new(move |cc| {
            eprintln!("ray: window up {} ms after start", since_start());
            // (the scene's flames are not waited for from here on)
            window_up.store(true, std::sync::atomic::Ordering::Relaxed);
            let (v, scene, cache, settings, full) = compiled.join().unwrap_or_else(|_| Err("ray: the scene could not be compiled".into()))?;
            let mut app = App::new(cc.egui_ctx.clone(), path, v, scene, cache, settings, config);
            app.mtime = read_at;
            let kept = recover::dir();
            app.desk.held = if its_file { recover::Held::of(&kept, &app.path) } else { recover::Held::new(&kept) };
            app.offer_kept();
            app.full_flames = full;
            if let Some((png, m)) = &shot {
                app.take_moment(png, m);
            }
            if let Some(e) = &config_error {
                app.say(format!("preferences: {e}"));
            }
            app.config_error = config_error;
            app.remember();
            if browse && !none {
                app.file_dialog = Some(FileDialog::new(false, &app.path));
            }
            Ok(Box::new(app))
        }),
    )
    // (a scene that did not compile: its own words, as when it was compiled
    // before the window, without the window's "app creation error" on them)
    .map_err(|e| {
        let said = e.to_string();
        said.rfind("ray: ").map_or(said.clone(), |at| said[at..].to_string())
    })
}

/// A checkerboard floor, 2 km across, round `x`, `z`.
fn floor([x, z]: [f64; 2]) -> serde_json::Value {
    serde_json::json!({
        "name": "floor",
        "type": "terrain",
        "noise": "flat",
        "size": 2000,
        "base": 0,
        "position": [x, 0, z],
        "material": { "color": [0.5, 0.48, 0.45], "color2": [0.22, 0.21, 0.2], "texture": "checker", "texture_scale": 1, "roughness": 0.7, "space": "world" }
    })
}

/// Why a command is greyed out (its menu entry says so on hover).
fn why_not(act: Act) -> &'static str {
    match act {
        Act::Undo => "Nothing to undo.",
        Act::Redo => "Nothing to redo.",
        Act::Duplicate | Act::Delete | Act::Copy | Act::Cut | Act::Group | Act::Hide | Act::Lock | Act::Drop | Act::SetDown | Act::Repeat => "Select an object first.",
        Act::TakeApart => "Select a group first.",
        Act::Up => "Select a part of an object first.",
        Act::SelectAll => "The scene has no objects.",
        Act::Deselect => "Nothing is selected.",
        Act::Isolate => "Select an object first.",
        Act::QuickLoad => "Nothing quick saved yet (F5).",
        Act::Recover => "No unsaved edits were kept for this scene.",
        Act::Revert => "This scene has no file yet.",
        Act::RecordAround => "Not while recording, nor in game mode.",
        _ => "",
    }
}

/// How long the menu bar (or game mode's view) says where a recording went.
const VIDEO_NOTE_SECS: f32 = 20.0;

/// Opens a file or folder with the desktop's choice of program.
fn open_externally(p: &std::path::Path) {
    let _ = std::process::Command::new("xdg-open").arg(p).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).spawn();
}

/// A length as people say it, to three figures: metres down to nanometres.
fn length_text(m: f64) -> String {
    let (v, unit) = match m {
        m if m >= 1.0 => (m, "m"),
        m if m >= 1e-3 => (m * 1e3, "mm"),
        m if m >= 1e-6 => (m * 1e6, "µm"),
        m => (m * 1e9, "nm"),
    };
    let digits = if v >= 100.0 { 0 } else if v >= 10.0 { 1 } else { 2 };
    format!("{v:.digits$} {unit}")
}


/// The window's icon: assets/icon.png, a render of assets/icon.json.
fn icon() -> Option<egui::IconData> {
    let mut dec = png::Decoder::new(std::io::Cursor::new(&include_bytes!("../../assets/icon.png")[..]));
    dec.set_transformations(png::Transformations::normalize_to_color8() | png::Transformations::ALPHA);
    let mut reader = dec.read_info().ok()?;
    let mut rgba = vec![0; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut rgba).ok()?;
    rgba.truncate(info.buffer_size());
    (info.color_type == png::ColorType::Rgba).then_some(egui::IconData { rgba, width: info.width, height: info.height })
}

/// eframe's device for the window, with wgpu's smaller memory blocks: by
/// default it takes host memory in 128 MB blocks, and pins them
fn window_device(backends: wgpu::Backends) -> eframe::egui_wgpu::WgpuConfiguration {
    use eframe::egui_wgpu::{WgpuSetup, WgpuSetupCreateNew};
    let mut base = WgpuSetupCreateNew::default();
    // (WGPU_BACKEND, when set, still decides)
    base.instance_descriptor.backends = wgpu::Backends::from_env().unwrap_or(backends);
    let make = base.device_descriptor.clone();
    eframe::egui_wgpu::WgpuConfiguration {
        wgpu_setup: WgpuSetup::CreateNew(WgpuSetupCreateNew {
            device_descriptor: std::sync::Arc::new(move |adapter| wgpu::DeviceDescriptor {
                memory_hints: wgpu::MemoryHints::MemoryUsage,
                ..make(adapter)
            }),
            ..base
        }),
        // RAY_PRESENT=vsync: wait for the display (tests compare the two)
        present_mode: if std::env::var("RAY_PRESENT").is_ok_and(|v| v == "vsync") { wgpu::PresentMode::AutoVsync } else { wgpu::PresentMode::AutoNoVsync },
        ..Default::default()
    }
}

/// A mouse drag in the view.
#[derive(Clone, Copy, PartialEq)]
enum Gesture {
    Look,
    /// turns the view about this point (Alt + drag): the point under the
    /// cursor as the drag began
    Orbit([f64; 3]),
    /// moves the camera in its plane; metres per point at the grabbed depth
    Pan(f32),
    /// carries `objects[top]`: distance along the ray and the offset from the
    /// grabbed point to its centre of mass
    Carry { top: usize, dist: f32, offset: Vec3 },
    /// slides what the handles have hold of (`App::hold`) along axis `axis`
    /// of the frame it stands in (the move handles): where it was in the
    /// world when grabbed, and where along the axis it was grabbed
    Axis { axis: usize, start: Vec3, grab: f32 },
    /// turns it (the rotate rings): its rotation in the world so far (for
    /// several, how far they are turned), and the pointer's angle about its
    /// centre on the screen last frame; while it is turned about the ring's
    /// axis (Shift, Ctrl), its rotation as that began and the angle turned
    /// since
    Turn { axis: usize, rot: Mat3, angle: f32, about: Option<(Mat3, f32)> },
    /// resizes it along its own axis `axis` (the scale handles): where along
    /// the axis it was grabbed, from `origin` along `dir`
    Size { axis: usize, grab: f32, origin: Vec3, dir: Vec3 },
    /// draws a box from here: the objects in it are selected too as it is
    /// let go (Ctrl + drag)
    Box(egui::Pos2),
}

impl Gesture {
    /// The axis of the handle being dragged; none when it is no handle.
    fn handle_axis(&self) -> Option<usize> {
        match *self {
            Gesture::Axis { axis, .. } | Gesture::Turn { axis, .. } | Gesture::Size { axis, .. } => Some(axis),
            _ => None,
        }
    }
}

/// What the handles have hold of while one is dragged, as it was grabbed.
enum Hold {
    /// the node at `at`, which stands in `frame`
    One { at: Place, frame: Frame, node: serde_json::Value },
    Several(Grip),
}

impl Hold {
    /// The objects of the list it is, or is part of.
    fn tops(&self) -> std::collections::HashSet<usize> {
        match self {
            Hold::One { at, .. } => std::iter::once(at.0).collect(),
            Hold::Several(g) => g.tops(),
        }
    }

    fn places(&self) -> Vec<Place> {
        match self {
            Hold::One { at, .. } => vec![at.clone()],
            Hold::Several(g) => g.places(),
        }
    }
}

/// A handle drag driven by RAY_TEST_DRAG=tool,axis,dx,dy[,keys] (tests):
/// the pointer is grabbed at the handle at frame 30, moved by (dx, dy)
/// points over 20 frames and let go (keys: 1 Shift held, 2 Ctrl, 3 both).
#[derive(Clone, Copy)]
struct TestDrag {
    tool: Tool,
    axis: usize,
    delta: egui::Vec2,
    shift: bool,
    ctrl: bool,
    /// the pointer now, and whether its button is down
    pos: egui::Pos2,
    down: bool,
    start: egui::Pos2,
    /// the pointer as the gesture last saw it
    prev: egui::Pos2,
}

/// The scene file a screenshot `png` was taken of, as its moment says:
/// saving its scene writes there, never into the picture.
fn still_source(png: &std::path::Path, moment: &serde_json::Value) -> PathBuf {
    moment
        .get("source")
        .and_then(serde_json::Value::as_str)
        .map(PathBuf::from)
        .filter(|p| p.extension().is_some_and(|x| x == "json"))
        .unwrap_or_else(|| png.with_extension("json"))
}

/// The scene that a screenshot `png` is of, which holds the scene `v`: the
/// file it is edited as, and whether that is its file. A scene that had none
/// when the picture was taken still has none, though a file may have come to
/// have the name it showed. (Older pictures do not say so: such a name, and
/// another scene in the file.)
fn still_home(png: &std::path::Path, moment: &serde_json::Value, v: &serde_json::Value) -> (PathBuf, bool) {
    let source = still_source(png, moment);
    let had_none = moment.get("unnamed").and_then(serde_json::Value::as_bool).unwrap_or_else(|| fresh::shows(&source) && !is_file_of(&source, v));
    if !source.exists() {
        (source, false)
    } else if had_none {
        (fresh::path(&fresh::folder(&source)), false)
    } else {
        (source, true)
    }
}

/// Whether the file `path` holds the scene `v` (the view aside).
fn is_file_of(path: &std::path::Path, v: &serde_json::Value) -> bool {
    crate::scene::read_doc(path).is_ok_and(|(mut on_disk, _)| {
        crate::scene::json::migrate(&mut on_disk);
        crate::scene::same_scene(&on_disk, v)
    })
}

/// Whether two paths are of one file that is there.
fn same_file(a: &std::path::Path, b: &std::path::Path) -> bool {
    std::fs::canonicalize(a).is_ok_and(|a| std::fs::canonicalize(b).is_ok_and(|b| a == b))
}

/// A screenshot in the Open window: its objects and what it shows (None:
/// a picture with no scene in it).
fn still_entry(png: &std::path::Path) -> Option<(usize, String)> {
    let f = std::io::BufReader::new(std::fs::File::open(png).ok()?);
    let t = crate::render::png_text(f, &[crate::scene::STILL_MOMENT]).ok()?.pop()??;
    let m: serde_json::Value = serde_json::from_str(&t).ok()?;
    let n = m.get("objects").and_then(serde_json::Value::as_u64).unwrap_or(0) as usize;
    let from = still_source(png, &m).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let mut d = format!("screenshot of {from}");
    if let Some(h) = m.pointer("/game/height").and_then(serde_json::Value::as_f64) {
        d += &format!(", the walker {} tall", length_text(h));
    }
    Some((n, d))
}

/// Where a screenshot of scene `stem` goes in `dir`: named by the local
/// time `stamp`, as recordings are; a second one within the same second
/// gets -2, -3...
fn shot_path(dir: &std::path::Path, stem: &str, stamp: &str) -> PathBuf {
    let base = format!("{stem}-{stamp}");
    let mut out = dir.join(format!("{base}.png"));
    for k in 2.. {
        if !out.exists() {
            break;
        }
        out = dir.join(format!("{base}-{k}.png"));
    }
    out
}

/// The first sentence of `text`, at most `max` characters (with … when cut).
fn first_sentence(text: &str, max: usize) -> String {
    let s = text.split_inclusive(". ").next().unwrap_or(text).trim_end();
    if s.chars().count() <= max {
        s.to_string()
    } else {
        format!("{}…", s.chars().take(max).collect::<String>().trim_end())
    }
}

/// What a screenshot of the whole window (P with the interface) is asked
/// with, so it is told from the recording's and the tests'.
#[derive(Clone, Copy, Debug)]
struct WindowShot;

/// The camera easing from one pose to another (the control socket's
/// `glide`) over `secs` of the scene's clock from `t0`, smoothly or at an
/// even rate: its position (none: it stays), and yaw, pitch and field of
/// view (radians, radians, degrees). Or (`orbit`) round a point by so many
/// radians, the point staying where it is in the view (`to_pos` and `to`
/// are then where that ends).
struct Glide {
    from_pos: [f64; 3],
    to_pos: Option<[f64; 3]>,
    from: [f32; 3],
    to: [f32; 3],
    t0: f64,
    secs: f32,
    linear: bool,
    orbit: Option<([f64; 3], f32)>,
    /// or through these poses in turn, in one smooth curve (the first is
    /// where it starts, `to_pos` and `to` the last): each a place and the
    /// yaw, pitch and field of view there
    path: Vec<Pose>,
}

/// A camera pose on a path: where it is, and its yaw and pitch (radians) and
/// field of view (degrees).
type Pose = ([f64; 3], [f32; 3]);

impl Glide {
    /// The camera's place (none: it stays), yaw, pitch and field of view a
    /// share `e` of the way through.
    fn at(&self, e: f32) -> (Option<[f64; 3]>, f32, f32, f32) {
        let pitch = self.from[1] + (self.to[1] - self.from[1]) * e;
        let fov = self.from[2] + (self.to[2] - self.from[2]) * e;
        if self.path.len() >= 2 {
            let (place, [yaw, pitch, fov]) = through(&self.path, e);
            return (Some(place), yaw, pitch, fov);
        }
        match self.orbit {
            // (from the start each time, not step by step: no drift)
            Some((pivot, angle)) => {
                let mut c = Camera::new(Vec3::ZERO, self.from[0], self.from[1], 60.0);
                c.set_exact(self.from_pos);
                c.orbit(pivot, angle * e, (self.to[1] - self.from[1]) * e);
                (Some(c.exact()), c.yaw, c.pitch, fov)
            }
            None => (self.to_pos.map(|to| std::array::from_fn(|i| self.from_pos[i] + (to[i] - self.from_pos[i]) * e as f64)), self.from[0] + (self.to[0] - self.from[0]) * e, pitch, fov),
        }
    }
}

/// The pose a share `e` of the way along a smooth curve through `knots` (two
/// at least), each leg the same share of the way: a Catmull-Rom spline, which
/// passes through every knot and keeps its direction across it (the ends
/// stand in for the knots there are none of beyond them).
fn through(knots: &[Pose], e: f32) -> Pose {
    let legs = knots.len() - 1;
    let s = e.clamp(0.0, 1.0) as f64 * legs as f64;
    let i = (s.floor() as usize).min(legs - 1);
    let u = s - i as f64;
    let k = |j: isize| &knots[(i as isize + j).clamp(0, legs as isize) as usize];
    let (p0, p1, p2, p3) = (k(-1), k(0), k(1), k(2));
    let curve = |a: f64, b: f64, c: f64, d: f64| 0.5 * (2.0 * b + (c - a) * u + (2.0 * a - 5.0 * b + 4.0 * c - d) * u * u + (3.0 * b - a - 3.0 * c + d) * u * u * u);
    let place = std::array::from_fn(|n| curve(p0.0[n], p1.0[n], p2.0[n], p3.0[n]));
    let look = std::array::from_fn(|n| curve(p0.1[n] as f64, p1.1[n] as f64, p2.1[n] as f64, p3.1[n] as f64) as f32);
    (place, look)
}

/// A path's poses with each yaw the short way round from the one before
/// (a path from 350 degrees to 10 turns 20, not 340 the other way).
fn short_way(mut knots: Vec<Pose>) -> Vec<Pose> {
    let (pi, tau) = (std::f32::consts::PI, std::f32::consts::TAU);
    for i in 1..knots.len() {
        let before = knots[i - 1].1[0];
        knots[i].1[0] = before + (knots[i].1[0] - before + pi).rem_euclid(tau) - pi;
    }
    knots
}

/// Flying through the saved views: seconds a leg, unless told.
const TOUR_LEG_SECS: f32 = 3.0;

/// The camera's clock: what glides and keys held over the control socket
/// keep time on. It is the wall clock's, whatever the scene's does (Z holds
/// the scene, not the camera), except that while frames are rendered whole
/// it moves with the recording's, a frame of the video at a time; and it
/// reads the same either side of the moment that begins or ends.
#[derive(Clone, Copy, Default)]
struct CamClock {
    /// how far behind the wall clock it is, while no frame is rendered whole
    behind: f64,
    /// how far ahead of the recording's clock it is, while one is
    ahead: f64,
}

impl CamClock {
    /// The time, at `wall` on the wall clock (seconds since the viewer
    /// started), `steady` on a recording's when frames are rendered whole.
    fn now(&self, wall: f64, steady: Option<f64>) -> f64 {
        match steady {
            Some(t) => t + self.ahead,
            None => wall - self.behind,
        }
    }

    /// Frames are rendered whole from here: the clock reads `was`, the
    /// recording's `t`.
    fn steady_starts(&mut self, was: f64, t: f64) {
        self.ahead = was - t;
    }

    /// The recording is over, at `wall` on the wall clock and `t` on its own.
    fn steady_ends(&mut self, wall: f64, t: f64) {
        self.behind = wall - (t + self.ahead);
    }
}

/// The share of the time frames rendered whole may keep the GPU and the CPU
/// busy (a steady recording's, a screenshot's; the control socket's
/// render_video says its own, this by default): after each pass the
/// renderer rests for the remainder, so that a long render leaves the
/// desktop usable.
const WHOLE_LOAD: f32 = 0.9;

/// Once around (View > Go once around): how long it takes, seconds.
const AROUND_SECS: f32 = 8.0;

/// A screenshot rendering whole (P): the moment as it was when P went down
/// (the file and the picture's text chunks: keyword, text, compressed),
/// written once the view, held still at the screenshot's size, has every
/// sample (`posted`: the job it waits for, once it is posted).
struct Still {
    out: PathBuf,
    text: Vec<(&'static str, String, bool)>,
    posted: Option<u64>,
}

/// What the selected object's handles do (the view's toolbar, or T).
#[derive(Clone, Copy, PartialEq, Default)]
pub(super) enum Tool {
    #[default]
    Move,
    Rotate,
    Scale,
}

impl Tool {
    const ALL: [Tool; 3] = [Tool::Move, Tool::Rotate, Tool::Scale];

    fn label(self) -> &'static str {
        match self {
            Tool::Move => "Move",
            Tool::Rotate => "Rotate",
            Tool::Scale => "Scale",
        }
    }

    fn tip(self) -> &'static str {
        match self {
            Tool::Move => "Drag an x / y / z arrow to slide the object along that axis (Ctrl: on a 10 cm grid). A part of an object slides along the axes of what it is in; several objects go together. T cycles the tools.",
            Tool::Rotate => "Drag a ring to turn the object freely, like a trackball; hold Shift to turn it only about that ring's axis, Ctrl to turn it about that axis in steps of 15 degrees. Several turn about their middle. T cycles the tools.",
            Tool::Scale => "Drag a handle to resize the object evenly; hold Shift to stretch it only along that axis (its own axes: boxes, ellipsoids, clouds, cylinders, cones; a sphere becomes an ellipsoid; other shapes scale evenly). Several are resized evenly, about their middle. T cycles the tools.",
        }
    }
}

/// The selection's handles: where it is, the axes of the frame it stands in
/// (the world's, for an object of the list), how it is turned in the world,
/// each axis handle's ends on the screen (those axes to move, the object's
/// own to scale), and the rotate rings as screen polylines.
struct Handles {
    origin: Vec3,
    axes: [Vec3; 3],
    rot: Mat3,
    dirs: [Vec3; 3],
    arrows: [(egui::Pos2, egui::Pos2); 3],
    rings: [Vec<egui::Pos2>; 3],
}

const AXES: [Vec3; 3] = [Vec3::new(1.0, 0.0, 0.0), Vec3::Y, Vec3::new(0.0, 0.0, 1.0)];
const AXIS_NAMES: [&str; 3] = ["x", "y", "z"];
const AXIS_COLORS: [egui::Color32; 3] =
    [egui::Color32::from_rgb(0xe0, 0x48, 0x48), egui::Color32::from_rgb(0x4c, 0xc0, 0x50), egui::Color32::from_rgb(0x4a, 0x84, 0xf0)];

/// Where along the line `a + e * s` (unit `e`) comes closest to the ray
/// `o + d * t`; None when they are nearly parallel.
fn closest_on_axis(a: Vec3, e: Vec3, o: Vec3, d: Vec3) -> Option<f32> {
    let w = a - o;
    let b = e.dot(d);
    let denom = 1.0 - b * b;
    if denom < 1e-4 {
        return None;
    }
    Some((b * d.dot(w) - e.dot(w)) / denom)
}

/// A cloud node at `p`: a volume cloud, the default cumulus.
pub(crate) fn cloud_node(p: [f64; 3]) -> serde_json::Value {
    serde_json::json!({ "name": "cloud", "type": "cloud", "position": p })
}

/// A rotation by `a` radians about the unit axis `e`.
fn turn(e: Vec3, a: f32) -> Mat3 {
    let (s, c) = a.sin_cos();
    let t = 1.0 - c;
    Mat3 {
        m: [
            Vec3::new(t * e.x * e.x + c, t * e.x * e.y - s * e.z, t * e.x * e.z + s * e.y),
            Vec3::new(t * e.x * e.y + s * e.z, t * e.y * e.y + c, t * e.y * e.z - s * e.x),
            Vec3::new(t * e.x * e.z - s * e.y, t * e.y * e.z + s * e.x, t * e.z * e.z + c),
        ],
    }
}

/// Stretches a shape node along its own axis `axis` by `f`, where its kind
/// has a size along each axis: boxes, ellipsoids, clouds (`stretch`),
/// cylinders and cones (their radius for x and z); a sphere becomes an
/// ellipsoid. False for the rest.
fn stretch(n: &mut serde_json::Map<String, serde_json::Value>, axis: usize, f: f64) -> bool {
    use serde_json::Value;
    let round = |v: f64| Value::from((v * 1000.0).round() / 1000.0);
    let num = |n: &serde_json::Map<String, Value>, k: &str, d: f64| n.get(k).and_then(Value::as_f64).unwrap_or(d);
    let vec = |n: &serde_json::Map<String, Value>, k: &str, d: [f64; 3]| n.get(k).and_then(doc::as_vec3).unwrap_or(d);
    let sized = |n: &mut serde_json::Map<String, Value>, k: &str, mut v: [f64; 3]| {
        v[axis] *= f;
        n.insert(k.into(), Value::Array(v.iter().map(|&c| round(c)).collect()));
    };
    match n.get("type").and_then(Value::as_str).unwrap_or("") {
        "box" => {
            let v = vec(n, "size", [1.0; 3]);
            sized(n, "size", v);
        }
        "ellipsoid" => {
            let v = vec(n, "radii", [1.0, 0.5, 0.75]);
            sized(n, "radii", v);
        }
        "cloud" => {
            let v = vec(n, "stretch", [1.0; 3]);
            sized(n, "stretch", v);
        }
        "sphere" => {
            let r = num(n, "radius", 1.0);
            n.remove("radius");
            n.insert("type".into(), "ellipsoid".into());
            sized(n, "radii", [r; 3]);
        }
        // NURBS: the control points themselves (a revolve's heights, or its radii all round)
        "revolve" => {
            let mut prof = n.get("profile").cloned().unwrap_or_else(|| serde_json::to_value(crate::scene::json::vase()).unwrap_or_default());
            let k = if axis == 1 { 1 } else { 0 };
            for p in prof.as_array_mut().into_iter().flatten() {
                if let Some(c) = p.get(k).and_then(Value::as_f64) {
                    p[k] = round(c * f);
                }
            }
            n.insert("profile".into(), prof);
        }
        "nurbs" => {
            let mut pts = n.get("points").cloned().unwrap_or_else(|| serde_json::to_value(crate::scene::json::sheet()).unwrap_or_default());
            for p in pts.as_array_mut().into_iter().flatten().flat_map(|row| row.as_array_mut().into_iter().flatten()) {
                if let Some(c) = p.get(axis).and_then(Value::as_f64) {
                    p[axis] = round(c * f);
                }
            }
            n.insert("points".into(), pts);
        }
        "cylinder" | "cone" => {
            if axis == 1 {
                let h = num(n, "height", 1.0);
                n.insert("height".into(), round(h * f));
            } else {
                let r = num(n, "radius", 0.5);
                n.insert("radius".into(), round(r * f));
                if let Some(t) = n.get("top_radius").and_then(Value::as_f64) {
                    n.insert("top_radius".into(), round(t * f));
                }
            }
        }
        _ => return false,
    }
    true
}

/// The angle of `p` about `centre` on the screen, counterclockwise.
fn screen_angle(centre: egui::Pos2, p: egui::Pos2) -> f32 {
    (centre.y - p.y).atan2(p.x - centre.x)
}

/// The node `n`'s vector `key` (none: zero).
fn vec3_of(n: &serde_json::Value, key: &str) -> Vec3 {
    let p = n.get(key).and_then(doc::as_vec3).unwrap_or([0.0; 3]);
    Vec3::new(p[0] as f32, p[1] as f32, p[2] as f32)
}

fn position_in(doc: &Doc, at: &Place) -> Vec3 {
    doc.node(at.0, &at.1).map_or(Vec3::ZERO, |n| vec3_of(n, "position"))
}

/// The keys that fly the camera.
const FLY_KEYS: [egui::Key; 10] = [egui::Key::W, egui::Key::A, egui::Key::S, egui::Key::D, egui::Key::R, egui::Key::F, egui::Key::Q, egui::Key::E, egui::Key::C, egui::Key::Space];

/// Distance from `p` to the segment `a`-`b` (screen points).
fn segment_distance(p: egui::Pos2, a: egui::Pos2, b: egui::Pos2) -> f32 {
    let ab = b - a;
    let t = ((p - a).dot(ab) / ab.length_sq().max(1e-6)).clamp(0.0, 1.0);
    (p - (a + ab * t)).length()
}

/// `App::grip`'s last answer, and what it is the answer for. (Worked out for
/// every use of it, it took 13 ms of each frame with 1,600 selected.)
struct Gripped {
    version: u64,
    sel: Selection,
    near: Option<Vec3>,
    grip: Option<std::rc::Rc<Grip>>,
}

pub struct App {
    path: PathBuf,
    doc: Doc,
    scene: Arc<Scene>,
    compiled: u64,
    /// the emitters' copies (not in the document), and their version compiled
    emitters: emitter::Emitters,
    compiled_emit: u64,
    scene_id: u64,
    cache: TerrainCache,
    /// View > Isolate selection: the objects shown alone (their places
    /// among the document's objects, and how many there were then: with
    /// another count it is over), the scene with only them compiled for the
    /// view, and that scene's own compile cache. Only what is drawn and
    /// what a click lands on: the document, the physics and game mode have
    /// the whole scene
    pub(super) isolate: Option<(Vec<usize>, usize)>,
    isolated: Option<Arc<Scene>>,
    isolate_cache: TerrainCache,
    error: Option<String>,
    mtime: Option<SystemTime>,
    last_check: Instant,
    changed_on_disk: bool,
    message: Option<(String, Instant)>,
    settings: Settings,
    cam: Camera,
    speed: f32,
    sel: Selection,
    library: Library,
    lib_name: String,
    /// the material library window, its filter and the entry being renamed
    show_library: bool,
    /// the modifier library window
    show_modifiers: bool,
    /// a widget had the keyboard last frame (its Esc is not ours)
    had_focus: bool,
    /// the Environment window (sun, sky, time of day, fog)
    show_env: bool,
    /// the headlight's strength when L last turned it off
    headlight_was: f32,
    lib_filter: String,
    /// the object list's filter: only the rows with this in their name,
    /// type or material show (and the rows they are under)
    outline_filter: String,
    lib_edit: Option<library::LibEdit>,
    previews: previews::Previews,
    render: RenderThread,
    last_job: Option<Job>,
    texture: Option<egui::TextureHandle>,
    /// the GPU's name, error and shader build time, as the render thread last reported
    gpu_state: Option<(String, Option<String>, f32, bool, u32)>,
    /// the last frame shown (for screenshots)
    shown: Option<Arc<egui::ColorImage>>,
    stats: FrameStats,
    costs: Vec<ObjCost>,
    perf: Perf,
    heat: bool,
    profile: bool,
    physics: bool,
    show_scene: bool,
    show_render: bool,
    show_perf: bool,
    help: bool,
    /// Revert with unsaved edits waits for a second press until then
    revert_armed: Option<Instant>,
    /// Quick load was asked for once over unsaved edits
    quickload_armed: Option<Instant>,
    /// a recent scene was picked once over unsaved edits: which, and when
    recent_armed: Option<(PathBuf, Instant)>,
    /// a file is held over the window (it was said once what letting go
    /// does)
    drop_told: bool,
    /// unsaved edits to this scene that an earlier run kept (ui/recover.rs):
    /// the file and when it was written; File > Recover unsaved edits
    recovery: Option<(PathBuf, SystemTime)>,
    /// Recover was asked for once over this run's unsaved edits
    recover_armed: Option<Instant>,
    /// the document's version that this run's copy of the unsaved edits
    /// holds (0: none does), when it was written, and how a write failed
    /// since, if one did (then no version is held)
    kept_version: u64,
    last_keep: Instant,
    keep_failed: Arc<std::sync::Mutex<Option<String>>>,
    gesture: Option<Gesture>,
    /// what the selected object's handles do
    pub(super) tool: Tool,
    /// what the handle being dragged has hold of, and how many edits of the
    /// scene there had been when its step began (more: `still_held`)
    hold: Option<(Hold, u64)>,
    /// what the handles of several have hold of, as last worked out
    gripped: std::cell::RefCell<Option<Gripped>>,
    /// the node last clicked in the view, and where: of a `repeat`'s copies,
    /// the one the handles stand at
    clicked: Option<(Place, Vec3)>,
    /// the Repeat window, while it is open
    repeat: Option<arrange::Repeat>,
    /// objects placed by hand with the handles (top-level indices): they stay
    /// put, floating or not, until dropped; and how many objects there were
    /// (indices shift when that changes, so the set is cleared)
    placed: (std::collections::HashSet<usize>, usize),
    test_drag: Option<TestDrag>,
    /// RAY_TEST_ORBIT: the point the view is turning about
    test_orbit: Option<[f64; 3]>,
    /// RAY_TEST_WHEEL: where the camera was as the wheel turned
    test_wheel: Option<[f64; 3]>,
    /// the next click in the view says what the lens focuses on (Render >
    /// Camera > focus on; Esc gives it up)
    pick_focus: bool,
    file_dialog: Option<FileDialog>,
    /// the interface's own: toasts, the command palette, the looks' tiles
    desk: Desk,
    /// the control socket (the MCP server's way in), and screenshots it
    /// asked for that wait for the image to settle
    remote: Option<remote::Remote>,
    shots: Vec<control::PendingShot>,
    /// a screenshot of the whole window to ask egui for (Preferences: with
    /// the interface)
    /// since when, and the frame and time it was last asked at (None: not yet)
    window_shot: Option<(Instant, Option<(u32, Instant)>)>,
    /// a screenshot rendering whole (P), and MCP callers waiting for it
    still: Option<Still>,
    still_waiters: Vec<std::sync::mpsc::Sender<Result<serde_json::Value, String>>>,
    /// the control socket's waits (for a glide or a recording to end)
    waits: Vec<control::PendingWait>,
    /// draws the control socket's pictures from elsewhere (look.rs), from
    /// the first one asked for
    look_aside: Option<look::Aside>,
    /// how the last one went: its file, or why it failed
    last_still: Option<Result<PathBuf, String>>,
    /// jobs posted to the render thread, and the one the shown image is of
    posted: u64,
    shown_serial: u64,
    /// the scene (its number) the walker of game mode last took a step in
    game_scene: u64,
    world: physics::World,
    /// what the scene sounds like (sound.rs)
    sound: sound::State,
    /// how far the physics has fallen behind since the scene was opened,
    /// seconds: the time its steps let go (`physics::World::budget`)
    pub(super) physics_behind: f32,
    /// the share of the clock's time its last steps kept up with (1: all
    /// of it), and when it last stepped
    physics_pace: f32,
    physics_stepped: Instant,
    /// the scene as opened (Reset scene goes back to it), and whether the
    /// file still holds it (no save since)
    original: serde_json::Value,
    original_on_disk: bool,
    /// the water's clock starts here
    clock: Instant,
    /// the scene held still (Act::Pause): the scene's clock as it stopped
    paused: Option<f64>,
    /// the moment of the rain the view shows (`rain_moment`), by the
    /// scene's clock
    rain_at: f64,
    /// the camera's clock against the wall's and a steady recording's
    /// (cam_now)
    cam_clock: CamClock,
    /// a top-level object whose physics changed in the inspector: it moves
    /// again at once
    pub(super) wake: Option<usize>,
    /// the inspector's work, kept while its node is the same but for where it
    /// is (a body moving under the physics changes the document every frame):
    /// the object's mass without a `mass` of its own, and the node with its
    /// defaults filled in
    natural_mass: Option<inspector::MassCache>,
    /// the density of an object's material as the inspector last looked it
    /// up: for which state of the document, of which object
    density_seen: Option<(u64, usize, Option<f32>)>,
    /// and how many nodes use a scene material, as last counted: for which
    /// state of the document, which material
    users_seen: Option<(u64, String, usize)>,
    defaults_cache: Option<inspector::DefaultsCache>,
    /// when the right button started charging a throw
    charge: Option<Instant>,
    /// what is left of the wheel's steps for the camera to move (it eases
    /// there: Config::smooth_wheel), and when the rest is taken at once
    dolly: [f64; 3],
    dolly_until: Instant,
    /// when the view or the scene last changed (fast-while-moving), and what
    /// they were then: the camera, the document, the settings that change
    /// the traced image
    last_change: Instant,
    /// when the compiled scene last changed, whatever changed it (an
    /// emitter's copies too, which are no edit), and which it was
    /// when an emitter's copies last moved, came or went (`restless`)
    emitter_moved: Instant,
    last_pose: [f32; 18],
    last_version: u64,
    last_trace: Settings,
    /// the fraction of the resolution a moving view is drawn at, steered to
    /// hold the frame rate asked for (settings.motion_fps), and the size the
    /// last moving view went out at
    motion: motion::Motion,
    /// the flames the scene shows as drafts, being drawn in full on a
    /// thread (`draw_full_flames`)
    full_flames: Option<FullFlames>,
    /// the pointer's present use has changed the document (a slider
    /// dragged, not a view turned): the flames it changes stay drafts
    /// until it is let go
    pointer_edits: bool,
    /// the floor under a scene that moves by itself (motion::Paced), and
    /// whether the moving job last posted was drawn at it
    paced: motion::Paced,
    paced_job: bool,
    /// the jobs up to this one were of the scene open before: what their
    /// passes took says nothing of this scene's frames
    motion_from: u64,
    motion_size: (usize, usize),
    /// when the last moving view went to the render thread (they go at the
    /// pace of the frame rate asked for), and whether the last job posted
    /// was a moving view's
    last_post: Instant,
    was_live: bool,
    /// when the recording last asked for a frame of the window
    last_capture: Instant,
    /// when there last was input (the pointer moved, a key, the wheel): for
    /// a while after, the still view's passes give way to a new view within
    /// a slice (RenderThread::alert)
    last_input: Instant,
    test_alert: Option<bool>,
    /// the refresh rate of the display the window is on, where the desktop
    /// says (display.rs)
    display_hz: Option<f32>,
    /// the moving view's images a second, smoothed (0: not moving), and
    /// when the last one came
    view_fps: f32,
    last_live: Instant,
    last: Instant,
    frame_ms: f32,
    view_rect: egui::Rect,
    render_size: (usize, usize),
    /// the view's size in pixels (whatever the render scale)
    view_px: (f32, f32),
    /// game mode: the walker (None: editing), and the eye it last put the
    /// camera at (a camera moved otherwise, by a quick load or a remote,
    /// starts the walker there anew)
    game: Option<game::Game>,
    shove: shove::Shove,
    game_eye: [f64; 3],
    /// game mode: Shift tapped while moving keeps it running until it stops;
    /// and whether Shift was down last frame (egui has no key event for it)
    run_on: bool,
    shift_was: bool,
    /// keys and mouse buttons held from outside (the control socket's
    /// `hold`): each name, until when (the scene's clock), and whether it
    /// went down yet
    held: Vec<(String, f64, bool)>,
    /// the camera easing to a pose (the control socket's `glide`), and the
    /// glides queued after it
    glides: std::collections::VecDeque<Glide>,
    /// game mode's gravity gun: charging since (the left button held);
    /// armed once the button has been up (the click that started game mode
    /// does not fire it); when it last fired (its flash); whether something
    /// it can move is under the crosshair, in reach
    /// (the scene's clock)
    gun: Option<f64>,
    gun_armed: bool,
    gun_shot: Option<f64>,
    gun_target: bool,
    /// game mode holds the pointer (the desktop lets go when the window
    /// loses focus; it is taken again when it comes back)
    game_grab: bool,
    /// a Tab (true: Shift+Tab) taken from egui's input (raw_input_hook), to
    /// carry out this frame
    tab: Option<bool>,
    /// the preferences (config.rs: for every scene), their window, and what
    /// went wrong reading or writing them
    config: config::Config,
    show_prefs: bool,
    config_error: Option<String>,
    /// the preferences as last written (a change anywhere is saved); when
    /// "Back to the defaults" asked to be clicked again
    config_saved: config::Config,
    prefs_reset_armed: Option<Instant>,
    /// tests: the microphone for recordings, whatever the preferences say
    test_mic: Option<bool>,
    /// the pointer is at work on something (a slider, a number or a handle
    /// dragged), as egui said when this frame began: what changes then may
    /// be shown as a draft (`compiler`). Tests: RAY_TEST_DRAFT=1 has it at
    /// work all the time
    pointer_at_work: bool,
    test_draft: bool,
    /// the encoder has been asked about (record::probe)
    probed: bool,
    /// tests (RAY_TEST_SLIDE=key,points): the inspector's number for `key`
    /// dragged that many points to the right with the pointer: pressed at
    /// frame 30, moved over frames 31 to 50, let go at frame 60. With
    /// `,again` after the points, dragged a second time straight away:
    /// pressed at frame 64, moved over 65 to 74, let go at 80
    test_slide: Option<(String, f32, bool)>,
    /// tests (with RAY_TEST_SLIDE, RAY_TEST_OPEN_AT or RAY_TEST_DRAFTS=1):
    /// how many flames showed as drafts at the last frame, to say when
    /// that changes
    test_drafts: Option<u32>,
    /// the document and the emitters' copies for which compiling a draft
    /// again in full did not work (so that it is not tried every frame)
    in_full_failed: Option<(u64, u64)>,
    /// recording the window (F10); a stopped recording finishing its file;
    /// the window's size in pixels; the window's title as last set
    recorder: Option<record::Recorder>,
    /// a steady recording's clock (the scene moves a frame of the video at
    /// a time); after one, how far the scene's clock is behind the wall's
    steady: Option<record::Steady>,
    clock_behind: f64,
    /// videos being finished
    record_done: Vec<record::Finishing>,
    window_px: [usize; 2],
    title: String,
    /// the last finished recording (absolute path) and when it was saved:
    /// the menu bar (or game mode's view) says so for a while, with buttons
    /// to play it and open its folder
    last_video: Option<(PathBuf, Instant)>,
    /// why the last recording failed (until the next starts)
    record_error: Option<String>,
    /// the cost view: per object, nanoseconds per evaluation of its shape
    prices: Vec<f32>,
    rng: u64,
    /// RAY_TEST_SHOT=path RAY_TEST_FRAMES=n: capture the window after n frames and quit (tests)
    test_shot: Option<(PathBuf, u32)>,
    /// the heap at the last test log line
    #[cfg(feature = "profile")]
    heap: crate::prof::Heap,
    frames: u32,
    /// RAY_PACE=from-to: frame pacing measured over those frames (pace.rs)
    pace: Option<pace::Pace>,
    /// egui's context (the clipboard is reached through it)
    ctx: egui::Context,
}

/// How long a closing window waits for its videos to be finished.
const VIDEO_FINISH: std::time::Duration = std::time::Duration::from_secs(15);

/// What the interface keeps for itself, nothing of the scene.
#[derive(Default)]
struct Desk {
    toasts: toasts::Toasts,
    /// the command palette, while it is open
    palette: Option<palette::Palette>,
    tiles: looks::Tiles,
    /// the picture's settings made by hand that a look took the place of
    before: Option<crate::settings::Settings>,
    /// a look saved into the file: its settings, and the scene's own under it
    under: Option<looks::Under>,
    /// the scene in hand as its unsaved edits are kept (recover.rs): how
    /// many times this run has written them, and what with the last
    held: recover::Held,
    writes: u64,
    kept_look: Option<looks::Aside>,
    /// scenes without a file left unsaved, and when they were looked for
    left: Vec<fresh::Left>,
    looked: Option<Instant>,
    /// the kept copy that was to be discarded (it takes a second time)
    away_armed: Option<(PathBuf, Instant)>,
    /// the window was to be closed with edits that cannot be kept
    close_armed: Option<Instant>,
    /// the scene's file was not there when last looked for; and the
    /// document's version, if it had no edits when the file came to be
    /// another that could not be loaded
    gone: bool,
    to_load: Option<u64>,
    /// New scene asked for over unsaved edits (it takes a second time)
    new_armed: Option<Instant>,
    /// how far each step of RAY_TEST_INPUT is (tests)
    script: Vec<u8>,
    /// the scene browser's pictures (from when it is first opened)
    thumbs: Option<thumbs::Thumbs>,
}

/// The time the physics may take of a frame of the window: beyond it the
/// simulation runs slow and the window keeps its rate. Not of a frame
/// rendered whole (a video's): those take their physics whole.
const PHYSICS_A_FRAME: std::time::Duration = std::time::Duration::from_millis(10);

/// The least time between two frames of the window (about 170 a second at most),
/// and under test (a 60 Hz display's).
const MIN_FRAME: std::time::Duration = std::time::Duration::from_millis(6);
const TEST_FRAME: std::time::Duration = std::time::Duration::from_micros(16_667);
/// How long after the last input someone is taken to be at the controls.
const ALERT: std::time::Duration = std::time::Duration::from_secs(2);

/// How long the camera takes to glide to a saved view, seconds.
const VIEW_GLIDE_SECS: f32 = 0.6;

/// The wheel's eased step: how long it takes to cover 63% of what is left
/// (95% after three times this, all of it after six).
const DOLLY_SECS: f32 = 0.06;

/// The share of what is left that an eased move covers in `dt` seconds, when
/// it covers 63% every `tau`.
fn ease_share(dt: f32, tau: f32) -> f32 {
    1.0 - (-dt.max(0.0) / tau.max(1e-6)).exp()
}

/// The wheel's step toward a point `t` metres off for `notches` notches,
/// `going` metres of earlier steps still to be moved: each notch takes 15%
/// off the distance that will be left (back: puts it on again), so however
/// fast the notches come the camera stops short of the point.
fn wheel_step(t: f32, going: f32, notches: f32) -> f32 {
    (t - going).max(0.0) * (1.0 - 0.85f32.powf(notches))
}

/// The most pixels a frame may have (about 12 MP, e.g. 4620 x 2600; memory
/// and the texture stay reasonable) and the longest side (the GPU's texture limit).
const MAX_PIXELS: f32 = 12.0e6;
const MAX_SIDE: f32 = 8192.0;

/// The render size for a view of `w` x `h` pixels: shrunk evenly (never per
/// axis, which would squash the image) to fit the limits.
fn render_size(w: f32, h: f32) -> (usize, usize) {
    let (w, h) = (w.max(8.0), h.max(8.0));
    let k = (MAX_PIXELS / (w * h)).sqrt().min(MAX_SIDE / w).min(MAX_SIDE / h).min(1.0);
    (((w * k) as usize).max(8), ((h * k) as usize).max(8))
}

/// A steady recording's frame size for `w` x `h` asked for: within the
/// render's limits (render_size), and even (the encoder's 4:2:0 wants it).
fn video_size(w: f32, h: f32) -> [usize; 2] {
    let (w, h) = render_size(w.max(16.0), h.max(16.0));
    [w & !1, h & !1]
}

fn mtime(p: &std::path::Path) -> Option<SystemTime> {
    std::fs::metadata(p).and_then(|m| m.modified()).ok()
}

impl App {
    fn new(
        ctx: egui::Context,
        path: PathBuf,
        v: serde_json::Value,
        scene: Arc<Scene>,
        cache: TerrainCache,
        settings: Settings,
        config: config::Config,
    ) -> App {
        style::apply(&ctx);
        let problems = (!scene.problems.is_empty()).then(|| scene.problems.join("; "));
        let cam = crate::start_camera(&scene);
        let speed = scene.camera.speed;
        let mut app = App {
            // (`launch` has it from before the file was read)
            mtime: None,
            path,
            original: v.clone(),
            original_on_disk: true,
            clock: Instant::now(),
            paused: None,
            rain_at: 0.0,
            cam_clock: CamClock::default(),
            wake: None,
            natural_mass: None,
            density_seen: None,
            users_seen: None,
            defaults_cache: None,
            doc: Doc::new(v),
            scene,
            compiled: 1,
            emitters: emitter::Emitters::default(),
            compiled_emit: 0,
            scene_id: FIRST_SCENE,
            cache,
            isolate: None,
            isolated: None,
            isolate_cache: TerrainCache::default(),
            error: problems,
            last_check: Instant::now(),
            changed_on_disk: false,
            message: None,
            settings,
            cam,
            speed,
            sel: Selection::None,
            library: Library::load(),
            lib_name: String::new(),
            show_library: false,
            show_modifiers: std::env::var_os("RAY_TEST_MODIFIERS").is_some(),
            had_focus: false,
            show_env: false,
            headlight_was: 1.0,
            lib_filter: String::new(),
            outline_filter: std::env::var("RAY_TEST_FILTER").unwrap_or_default(),
            lib_edit: None,
            previews: previews::Previews::new(ctx.clone()),
            render: RenderThread::start(ctx.clone()),
            gpu_state: None,
            last_job: None,
            texture: None,
            shown: None,
            stats: FrameStats::default(),
            costs: Vec::new(),
            perf: Perf::new(),
            heat: false,
            profile: true,
            physics: true,
            show_scene: true,
            show_render: true,
            show_perf: true,
            help: false,
            revert_armed: None,
            quickload_armed: None,
            recent_armed: None,
            drop_told: false,
            recovery: None,
            recover_armed: None,
            kept_version: 0,
            last_keep: Instant::now(),
            keep_failed: Default::default(),
            gesture: None,
            tool: Tool::default(),
            hold: None,
            gripped: Default::default(),
            clicked: None,
            repeat: None,
            placed: Default::default(),
            test_drag: None,
            test_orbit: None,
            test_wheel: None,
            pick_focus: false,
            file_dialog: None,
            desk: Desk::default(),
            remote: if std::env::var_os("RAY_NO_SOCKET").is_some() { None } else { remote::Remote::start(ctx.clone()) },
            shots: Vec::new(),
            window_shot: None,
            still: None,
            still_waiters: Vec::new(),
            waits: Vec::new(),
            look_aside: None,
            last_still: None,
            posted: 0,
            shown_serial: 0,
            // (a frame of the window waits for the physics: no more than
            // this of it, the simulation running slow beyond)
            game_scene: 0,
            world: physics::World::within(PHYSICS_A_FRAME),
            sound: sound::State::new(),
            physics_behind: 0.0,
            physics_pace: 1.0,
            physics_stepped: Instant::now(),
            charge: None,
            dolly: [0.0; 3],
            dolly_until: Instant::now(),
            last_change: Instant::now(),
            emitter_moved: Instant::now(),
            last_pose: [0.0; 18],
            last_version: 0,
            last_trace: settings.trace_key(),
            motion: motion::Motion::unknown(),
            full_flames: None,
            pointer_edits: false,
            paced: motion::Paced::default(),
            paced_job: false,
            motion_from: 0,
            motion_size: (0, 0),
            last_post: Instant::now(),
            was_live: false,
            last_capture: Instant::now(),
            last_input: Instant::now(),
            test_alert: std::env::var("RAY_TEST_ALERT").ok().map(|v| v != "0"),
            display_hz: None,
            view_fps: 0.0,
            last_live: Instant::now(),
            last: Instant::now(),
            frame_ms: 0.0,
            view_rect: egui::Rect::NOTHING,
            render_size: (0, 0),
            view_px: (0.0, 0.0),
            game: None,
            shove: Default::default(),
            game_eye: [0.0; 3],
            run_on: false,
            shift_was: false,
            held: Vec::new(),
            glides: Default::default(),
            gun: None,
            gun_armed: false,
            gun_shot: None,
            gun_target: false,
            game_grab: false,
            tab: None,
            config_saved: config.clone(),
            prefs_reset_armed: None,
            config,
            show_prefs: false,
            config_error: None,
            test_mic: None,
            pointer_at_work: false,
            probed: false,
            test_draft: std::env::var_os("RAY_TEST_DRAFT").is_some(),
            test_slide: std::env::var("RAY_TEST_SLIDE").ok().and_then(|v| {
                let mut parts = v.split(',');
                Some((parts.next()?.to_string(), parts.next()?.trim().parse().ok()?, parts.next().is_some_and(|p| p.trim() == "again")))
            }),
            test_drafts: ["RAY_TEST_SLIDE", "RAY_TEST_OPEN_AT", "RAY_TEST_DRAFTS"].iter().any(|k| std::env::var_os(k).is_some()).then_some(0),
            in_full_failed: None,
            recorder: None,
            steady: None,
            clock_behind: 0.0,
            record_done: Vec::new(),
            window_px: [0, 0],
            title: String::new(),
            last_video: None,
            record_error: None,
            prices: Vec::new(),
            rng: SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map(|d| d.as_nanos() as u64).unwrap_or(7),
            #[cfg(feature = "profile")]
            heap: crate::prof::heap(),
            test_shot: std::env::var_os("RAY_TEST_SHOT").map(|p| {
                let n = std::env::var("RAY_TEST_FRAMES").ok().and_then(|v| v.parse().ok()).unwrap_or(30);
                (PathBuf::from(p), n)
            }),
            frames: 0,
            pace: pace::Pace::from_env(),
            ctx: ctx.clone(),
        };
        app.desk.under = looks::recall(&looks::file(), &app.path);
        // RAY_TEST_SELECT=n selects object n, n/a/b its part a's part b,
        // several of these apart by + all of them, =env the environment
        // (tests)
        match std::env::var("RAY_TEST_SELECT").ok().as_deref() {
            Some("env") => app.show_env = true,
            Some(all) => {
                let place = |i: &str| -> Option<Place> {
                    let mut it = i.split('/').map(str::parse::<usize>);
                    Some((it.next()?.ok()?, it.flatten().collect()))
                };
                app.sel = Selection::of(all.split('+').filter_map(place).collect());
            }
            None => {}
        }
        // RAY_TEST_PREFS=1: the Preferences window shows (tests)
        app.show_prefs = std::env::var_os("RAY_TEST_PREFS").is_some();
        // RAY_TEST_OPEN=1: the Open window shows (tests)
        // RAY_TEST_PALETTE=text: the command palette with that typed (tests)
        app.desk.palette = std::env::var("RAY_TEST_PALETTE").ok().map(|q| palette::Palette::with(&q));
        // RAY_TEST_LOOK=n: look n put on (tests)
        if let Some(i) = std::env::var("RAY_TEST_LOOK").ok().and_then(|v| v.parse::<usize>().ok())
            && i < looks::LOOKS.len()
        {
            app.set_look(i);
        }
        if std::env::var_os("RAY_TEST_OPEN").is_some() {
            app.file_dialog = Some(FileDialog::new(false, &app.path));
        }
        if let Ok(v) = std::env::var("RAY_TEST_DRAG") {
            let f: Vec<&str> = v.split(',').collect();
            let num = |i: usize| f.get(i).and_then(|v| v.trim().parse::<f32>().ok()).unwrap_or(0.0);
            let tool = match f.first().map(|t| t.trim()) {
                Some("rotate") => Tool::Rotate,
                Some("scale") => Tool::Scale,
                _ => Tool::Move,
            };
            app.tool = tool;
            let p = egui::Pos2::ZERO;
            let keys = num(4) as u32;
            app.test_drag = Some(TestDrag { tool, axis: num(1) as usize, delta: egui::vec2(num(2), num(3)), shift: keys & 1 != 0, ctrl: keys & 2 != 0, pos: p, down: false, start: p, prev: p });
        }
        // RAY_TEST_LIBRARY=1 opens the material library (tests)
        app.show_library = std::env::var_os("RAY_TEST_LIBRARY").is_some();
        // RAY_TEST_HELP=1 opens the help, =controls or =materials on that tab (tests)
        if let Ok(v) = std::env::var("RAY_TEST_HELP") {
            app.help = true;
            match v.as_str() {
                "controls" => help::show_tab(&ctx, help::Tab::Controls),
                "materials" => help::show_tab(&ctx, help::Tab::Materials),
                _ => {}
            }
        }
        if std::env::var_os("RAY_TEST_CHARGE").is_some() {
            app.charge = Instant::now().checked_sub(std::time::Duration::from_millis(700));
        }
        app.heat = std::env::var_os("RAY_TEST_HEAT").is_some();
        // RAY_TEST_DROP=n: object n falls from where it is; =all: every
        // object that can move does, as Drop all (physics tests)
        match std::env::var("RAY_TEST_DROP").ok().as_deref() {
            Some("all") => app.drop_all(),
            Some(i) => {
                if let Ok(top) = i.parse::<usize>()
                    && let Some(b) = physics::body_of(&app.doc.v, top)
                {
                    app.world.bodies.push(b);
                }
            }
            None => {}
        }
        app
    }

    fn say(&mut self, m: impl Into<String>) {
        let m = m.into();
        self.desk.toasts.push(&m);
        self.message = Some((m, Instant::now()));
    }

    /// A part of the frame ends here (pace.rs PARTS), when pacing is measured.
    fn lap(&mut self, part: usize) {
        if let Some(p) = &mut self.pace {
            p.lap(part);
        }
    }

    /// Recompiles when the document changed.
    fn compile(&mut self) {
        let doc_changed = self.doc.version != self.compiled;
        let changed = doc_changed || self.emitters.version != self.compiled_emit;
        if !self.pointer_at_work {
            self.pointer_edits = false;
        } else if doc_changed {
            self.pointer_edits = true;
        }
        let allowed = self.drafts_allowed();
        let versions = (self.doc.version, self.emitters.version);
        // (drafts are showing, and drawing them in full has not failed)
        let drafts = self.scene.drafts > 0 && self.in_full_failed != Some(versions);
        // what the thread has drawn in full goes into the compile cache,
        // whatever the pointer is doing (a compile with drafts takes a
        // flame that is there in full). Where the scene is to be in full
        // now, a frame to be rendered whole or the drafts turned off, the
        // thread is waited for
        let failed = self.take_full_flames(drafts && !allowed);
        // (in full here and now, drawing what is not there: also where the
        // thread is through and could not draw one, and this then says why)
        let now = drafts && (!allowed || failed);
        // (the flames it shows as drafts are all there in full: compiled
        // again, which takes no time. Not those the pointer is changing)
        let there = drafts && !now && !self.pointer_edits && self.scene.drafted.iter().all(|(key, _)| self.cache.has_flame(key));
        if changed || now || there {
            self.compiled = self.doc.version;
            self.compiled_emit = self.emitters.version;
            let compile: fn(&serde_json::Value, &mut crate::scene::TerrainCache) -> Result<Scene, String> = if now { Scene::from_value } else { self.compiler() };
            // the emitters' copies after the document's objects, known by their ids
            let scene = if self.emitters.particles.is_empty() {
                compile(&self.doc.v, &mut self.cache)
            } else {
                let mut v = self.doc.v.clone();
                let n = self.doc.objects().len();
                if let Some(objs) = v.get_mut("objects").and_then(serde_json::Value::as_array_mut) {
                    objs.extend(self.emitters.nodes());
                }
                let ids: Vec<usize> = self.emitters.particles.iter().map(|p| p.id).collect();
                compile(&v, &mut self.cache).map(|mut s| {
                    for o in &mut s.objects {
                        if o.doc_index >= n {
                            o.doc_index = ids.get(o.doc_index - n).copied().unwrap_or(usize::MAX);
                            // without physics they pass through everything
                            o.ghost |= self.emitters.find(o.doc_index).is_some_and(|p| !p.physics);
                        }
                    }
                    for c in &mut s.volumes {
                        if c.doc_index >= n {
                            c.doc_index = ids.get(c.doc_index - n).copied().unwrap_or(usize::MAX);
                        }
                    }
                    s
                })
            };
            match scene {
                Ok(s) => self.adopt(s),
                Err(e) => {
                    self.error = Some(e);
                    // (the drafts stay, and are not tried in full again
                    // every frame: when the document next changes)
                    if now || there {
                        self.in_full_failed = Some(versions);
                    }
                }
            }
            self.isolate_scene();
        }
        // (a thread at flames the scene shows no more, changed again or
        // drawn here: it stops)
        if self.full_flames.as_ref().is_some_and(|f| !self.scene.drafted.iter().any(|(key, _)| f.asked.contains(key))) {
            self.full_flames = None;
        }
        // the flames the scene shows as drafts are drawn in full on a
        // thread, the drafts showing until they are there. (Drawn here,
        // the window stood still for them as the button of a drag came up:
        // a tenth of a second for one of the flames scene's.) Not those the
        // pointer is changing, at every step of a slider another
        if allowed && !self.pointer_edits && self.scene.drafts > 0 && self.in_full_failed != Some(versions) {
            self.draw_full_flames();
        }
    }

    /// What the thread drawing flames in full has made so far, into the
    /// compile cache (`wait`: all it was asked for). True once it is
    /// through and could not draw a flame the scene shows as a draft (or
    /// ended without it).
    fn take_full_flames(&mut self, wait: bool) -> bool {
        let Some(f) = &mut self.full_flames else { return false };
        let always: &dyn Fn() -> bool = &|| true;
        let (ended, failed) = f.take(&mut self.cache, wait.then_some(always));
        if ended {
            self.full_flames = None;
        }
        failed.iter().any(|key| self.scene.drafted.iter().any(|(drafted, _)| drafted == key))
    }

    /// Has a thread draw in full the flames the scene shows as drafts that
    /// are not there yet. One at it already that was not asked for them
    /// all (a flame changed since) stops, and another begins.
    fn draw_full_flames(&mut self) {
        let missing: Vec<(String, crate::scene::flame::FlameSpec)> = self.scene.drafted.iter().filter(|(key, _)| !self.cache.has_flame(key)).cloned().collect();
        if missing.is_empty() || self.full_flames.as_ref().is_some_and(|f| missing.iter().all(|(key, _)| f.asked.contains(key))) {
            return;
        }
        self.full_flames = Some(FullFlames::draw(missing, Some(self.ctx.clone())));
    }

    /// Whether a flame may show as a quick draft at all now (drawn in full
    /// it takes a tenth of a second or more): not where a frame is to be
    /// rendered whole (a screenshot, a video: those are of the scene in
    /// full, and `compile` draws it so before they begin), nor with
    /// Preferences > Performance > draft flames first off.
    fn drafts_allowed(&self) -> bool {
        self.config.draft_flames && self.steady.is_none() && self.shots.is_empty()
    }

    /// How a scene is compiled now: where drafts are allowed, with a quick
    /// draft of every flame that is not there in full. The window's
    /// thread, which compiles, then draws no flame in full: a slider's
    /// every step waited for one, and so did a preset picked, a value
    /// typed, an undo, a flame pasted and an edit over the control socket
    /// (a flame of 300 million points pasted: the window stood for 1.8
    /// s). They are drawn in full on a thread (`draw_full_flames`) and
    /// come when they are done. Else in full.
    pub(super) fn compiler(&self) -> fn(&serde_json::Value, &mut crate::scene::TerrainCache) -> Result<Scene, String> {
        if self.drafts_allowed() { Scene::from_value_draft } else { Scene::from_value }
    }

    /// View > Isolate selection: the scene with only those objects, compiled
    /// for the view (the others switched off in a copy of the document,
    /// their places kept, with a compile cache of its own: the scene's own
    /// would forget what the others are made of). None shows alone when
    /// the objects are another number than they were (one added or taken
    /// out: which is which is not known any more).
    fn isolate_scene(&mut self) {
        self.isolated = None;
        let Some((tops, count)) = &self.isolate else { return };
        if *count != self.doc.objects().len() || tops.iter().any(|t| t >= count) {
            self.isolate = None;
            return;
        }
        let mut v = self.doc.v.clone();
        if let Some(objects) = v.get_mut("objects").and_then(serde_json::Value::as_array_mut) {
            for (i, o) in objects.iter_mut().enumerate() {
                if !tops.contains(&i)
                    && let Some(o) = o.as_object_mut()
                {
                    o.insert("disabled".into(), true.into());
                }
            }
        }
        // (flames the scene has in full are not drawn again for it)
        for (key, grid) in self.cache.full_flames() {
            self.isolate_cache.put_flame(key, grid);
        }
        match self.compiler()(&v, &mut self.isolate_cache) {
            Ok(s) => self.isolated = Some(Arc::new(s)),
            Err(_) => self.isolate = None,
        }
    }

    /// The scene the view shows and a click lands in: the whole one, or
    /// with one object alone (View > Isolate selection).
    pub(super) fn seen(&self) -> &Scene {
        self.isolated.as_deref().unwrap_or(&self.scene)
    }

    /// A newly compiled scene becomes the one drawn.
    fn adopt(&mut self, s: Scene) {
        // objects that would not compile are left out, and said so
        self.error = (!s.problems.is_empty()).then(|| format!("{} (left out until fixed; Ctrl+Z undoes the edit)", s.problems.join("; ")));
        self.scene = Arc::new(s);
        self.scene_id += 1;
    }

    /// Reloads the file (discarding edits).
    fn reload(&mut self, reset_camera: bool) {
        self.mtime = mtime(&self.path);
        self.changed_on_disk = false;
        match crate::scene::read_doc(&self.path).map(|(v, _)| v) {
            Ok(mut v) => {
                // (the file as it is, loaded: this run's edits are given
                // up, by Revert asked for twice or a file changed on disk
                // with none here)
                self.desk.held.given_up();
                (self.kept_version, self.desk.writes) = (0, 0);
                crate::scene::json::migrate(&mut v);
                self.original = v.clone();
                self.original_on_disk = true;
                self.doc = Doc::new(v);
                self.compiled = 0;
                self.emitters.clear();
                self.world.bodies.clear();
                self.world.ripples.clear();
                self.physics_behind = 0.0;
                (self.isolate, self.isolated) = (None, None);
                self.placed.0.clear();
                (self.gesture, self.hold) = (None, None);
                self.sel = self.sel.there(&self.doc.v);
                self.desk.under = looks::recall(&looks::file(), &self.path);
                self.compile();
                if self.error.is_none() {
                    if reset_camera {
                        self.cam = crate::start_camera(&self.scene);
                        self.speed = self.scene.camera.speed;
                    }
                    self.say(format!("loaded {}", self.path.display()));
                }
            }
            Err(e) => {
                self.error = Some(format!("{}: {e}", self.path.display()));
                // (half written, or broken by hand: what is here is not what
                // it holds, and stays until it can be read)
                self.unlike_file();
            }
        }
    }

    /// Whether nothing would be lost if the file were loaded: no edits here
    /// (since it last could not be), nor any just undone, whose way back
    /// would go with the scene.
    fn untouched(&self) -> bool {
        (!self.doc.dirty || self.desk.to_load == Some(self.doc.version)) && !self.doc.can_redo()
    }

    /// The scene's file is another now, and is not loaded: the scene counts
    /// as unsaved. Were there no edits here, the file is still to be loaded
    /// when it changes again.
    fn unlike_file(&mut self) {
        self.desk.to_load = self.untouched().then_some(self.doc.version);
        self.changed_on_disk = true;
        self.doc.set_unsaved(true);
        // (nor is it kept yet, though nothing of it is new)
        self.kept_version = 0;
    }

    /// The camera (exactly where it is: close up a millimetre matters) and
    /// every render setting into the document `v`, as a file should open.
    fn view_into(&self, v: &mut serde_json::Value) {
        let c = self.cam;
        let x = |v: f32| v as f64;
        v["camera"] = serde_json::json!({
            "position": c.exact(),
            "yaw": c.yaw.to_degrees() as f64,
            "pitch": c.pitch.to_degrees() as f64,
            "fov": x(c.fov),
            "speed": x(self.speed),
        });
        if let Ok(s) = serde_json::to_value(self.settings) {
            v["render"] = s;
        }
    }

    /// The view and the settings into the document (what saving writes).
    fn store_view(&mut self) {
        let mut v = self.doc.v.clone();
        self.view_into(&mut v);
        if v != self.doc.v {
            self.doc.v = v;
            self.doc.touch();
        }
    }

    /// Saves the scene (saying how it went; the error for the MCP too).
    fn save(&mut self) -> Result<(), String> {
        self.save_as(self.path.clone(), false)
    }

    /// Saves to `path` and goes on editing that file. A scene that has no
    /// file yet goes over none that is there, unless that was agreed to
    /// (`over`), whoever asks and however late the file came.
    fn save_as(&mut self, path: PathBuf, over: bool) -> Result<(), String> {
        if path.extension().is_some_and(|x| x.eq_ignore_ascii_case("png")) {
            let e = "save failed: a scene saves as .json (a screenshot stays the picture it is)".to_string();
            self.say(e.clone());
            return Err(e);
        }
        // (the name is taken by an empty file: none can come between)
        let taken = self.untitled() && !over && {
            let r = std::fs::File::create_new(&path);
            if r.as_ref().is_err_and(|e| e.kind() == std::io::ErrorKind::AlreadyExists) {
                let e = format!("save failed: {} exists, and is another scene's file: save under another name", path.display());
                self.say(e.clone());
                return Err(e);
            }
            r.is_ok()
        };
        let under = self.under_look();
        self.store_view();
        // (no edit of the scene: a step back would have taken the camera and
        // the look saved out of the file's picture of them)
        self.doc.everywhere(&["camera", "render"]);
        match self.doc.save(&path) {
            Ok(at) => {
                looks::remember(&looks::file(), &path, under);
                self.desk.under = under;
                self.path = path;
                self.mtime = at;
                self.changed_on_disk = false;
                self.original_on_disk = false;
                // (saved as it is: nothing is kept of its edits. Others left
                // of this file, by another window or before, are offered)
                self.desk.held.saved(&self.path);
                (self.kept_version, self.desk.writes) = (self.doc.version, 0);
                self.recovery = self.kept_of_it();
                self.say(format!("saved {}", self.path.display()));
                self.remember();
                Ok(())
            }
            Err(e) => {
                if taken {
                    let _ = std::fs::remove_file(&path);
                }
                let e = format!("save failed: {e}");
                self.say(e.clone());
                Err(e)
            }
        }
    }

    /// The quick save slot (F5 / F9): the preferences say where.
    pub(super) fn quick_save_path(&self) -> PathBuf {
        config::expand(&self.config.quick_save)
    }

    /// Keeps everything as it is now in the quick save slot: the scene with
    /// its unsaved edits, the camera and every render setting.
    fn quick_save(&mut self) -> Result<(), String> {
        let path = self.quick_save_path();
        let said = |path: &std::path::Path| format!("quick saved to {}: the scene, the view and every setting (F9 brings them back)", path.display());
        // (the file being edited: a save like any other, after which nothing
        // is unsaved)
        if !self.untitled() && same_file(&self.path, &path) {
            self.save()?;
            self.say(said(&path));
            return Ok(());
        }
        let mut v = self.doc.v.clone();
        self.view_into(&mut v);
        let r = path
            .parent()
            .map_or(Ok(()), std::fs::create_dir_all)
            .map_err(|e| e.to_string())
            .and_then(|_| serde_json::to_string_pretty(&v).map_err(|e| e.to_string()))
            .and_then(|t| doc::write_whole(&path, &(t + "\n")).map_err(|e| e.to_string()));
        match r {
            Ok(_) => {
                looks::remember(&looks::file(), &path, self.under_look());
                self.say(said(&path));
                Ok(())
            }
            Err(e) => {
                let e = format!("quick save failed: {e}");
                self.say(e.clone());
                Err(e)
            }
        }
    }

    /// Back to the quick save (asking twice over unsaved edits).
    fn quick_load(&mut self) {
        let _ = self.quick_load_as(false);
    }

    /// Back to the quick save; with unsaved edits it asks twice unless
    /// `force` (a remote that means it). The edits are only given up once the
    /// quick save has loaded.
    pub(super) fn quick_load_as(&mut self, force: bool) -> Result<(), String> {
        let path = self.quick_save_path();
        if !path.exists() {
            self.say("nothing quick saved yet (F5 keeps the scene, the view and the settings)");
            return Err(format!("nothing quick saved yet ({})", path.display()));
        }
        let armed = force || self.quickload_armed.is_some_and(|t| t.elapsed().as_secs_f32() < 4.0);
        if self.doc.dirty && !armed {
            self.quickload_armed = Some(Instant::now());
            self.say("unsaved edits: Quick load again to discard them");
            return Err("unsaved edits: quick load again to discard them".into());
        }
        self.quickload_armed = None;
        match self.open(path.clone()) {
            Ok(()) => {
                self.say(format!("quick save loaded ({}; saving writes there)", path.display()));
                Ok(())
            }
            Err(e) => {
                self.say(format!("quick load failed: {e}"));
                Err(format!("quick load failed: {e}"))
            }
        }
    }

    /// Opens another scene file: its document, start view and render settings
    /// (the device and resolution scale stay unless the file sets them), with
    /// the physics reset. A file that does not load leaves the current scene as it is.
    /// A screenshot opens as the moment it was taken (take_moment).
    pub(super) fn open(&mut self, path: PathBuf) -> Result<(), String> {
        // (its time first: written while it is read, it is another file than
        // the one that shows, and is loaded again)
        let read_at = mtime(&path);
        let (mut v, moment) = crate::scene::read_doc(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        crate::scene::json::migrate(&mut v);
        let (scene, its_file) = moment.as_ref().map_or_else(|| (path.clone(), true), |m| still_home(&path, m, &v));
        let read_at = if moment.is_some() { mtime(&scene) } else { read_at };
        let kept = recover::dir();
        let held = if its_file { recover::Held::of(&kept, &scene) } else { recover::Held::new(&kept) };
        self.open_doc(scene, read_at, held, v, moment.as_ref().map(|m| (&*path, m)))
    }

    /// The scene in hand is to be left with edits not saved: they are kept as
    /// they are now, whoever asked for another and however often (the control
    /// socket's open and quick load ask no one). Where they cannot be, it is
    /// not left.
    fn keep_first(&mut self) -> Result<(), String> {
        if !self.doc.dirty {
            return Ok(());
        }
        self.keep_edits(true).map_err(|e| format!("{e}. Save them first (or, to leave them, turn off \"keep unsaved edits\" in the preferences)"))
    }

    /// The scene `v` in place of the one in hand, as `path`: its file, last
    /// written at `at`, or where it is `held` as a scene that has none, the
    /// name it shows. With a screenshot's `moment`, and that picture.
    fn open_doc(&mut self, path: PathBuf, at: Option<SystemTime>, held: recover::Held, mut v: serde_json::Value, moment: Option<(&std::path::Path, &serde_json::Value)>) -> Result<(), String> {
        crate::scene::json::migrate(&mut v);
        // (its flames show as quick drafts first, a picture at once, and
        // are drawn in full on a thread as after a drag: the flames scene's
        // five took half a second here, the window standing still. Not for
        // a frame to be rendered whole, nor with the drafts turned off)
        let scene = self.compiler()(&v, &mut self.cache).map_err(|e| format!("{}: {e}", moment.map_or(&*path, |m| m.0).display()))?;
        let mut s = crate::initial_settings(&scene, None)?;
        self.keep_first()?;
        if !self.doc.dirty {
            self.desk.held.forget();
        }
        (self.desk.held, self.desk.writes, self.desk.gone) = (held, 0, false);
        let set = |k: &str| scene.render.as_ref().is_some_and(|r| r.get(k).is_some());
        if !set("device") {
            s.device = self.settings.device;
        }
        if !set("scale") {
            s.scale = self.settings.scale;
        }
        self.settings = s;
        self.path = path;
        self.desk.before = None;
        // (by the scene's own path: a screenshot opened is of the scene it was
        // taken of)
        self.desk.under = looks::recall(&looks::file(), &self.path);
        self.mtime = at;
        self.changed_on_disk = false;
        self.original = v.clone();
        self.original_on_disk = true;
        self.doc = Doc::new(v);
        self.compiled = 0;
        self.emitters.clear();
        self.world.bodies.clear();
        self.world.ripples.clear();
        self.physics_behind = 0.0;
        (self.isolate, self.isolated) = (None, None);
        self.placed.0.clear();
        (self.gesture, self.hold) = (None, None);
        self.charge = None;
        self.sel = Selection::None;
        // (another scene is not held still)
        if let Some(t) = self.paused.take() {
            self.clock_behind = self.clock.elapsed().as_secs_f64() - t;
        }
        // (compiled above already: the document is that file, no emitters)
        self.adopt(scene);
        self.compiled = self.doc.version;
        self.compiled_emit = self.emitters.version;
        self.cam = crate::start_camera(&self.scene);
        self.stop_dolly();
        // (another scene's camera: a glide under way was the last one's)
        self.glides.clear();
        // (and nothing is known of what its frames take: not from the
        // passes of the scene before that are still to come back, either)
        self.motion = motion::Motion::unknown();
        self.paced = motion::Paced::default();
        // (and what the pointer was changing was the scene before)
        self.full_flames = None;
        self.pointer_edits = false;
        self.motion_from = self.posted;
        self.speed = self.scene.camera.speed;
        self.say(match self.desk.held.had() {
            Some(file) => format!("a scene whose file is gone ({}): Save asks for its name", file.display()),
            None if self.untitled() => "a new scene: Save gives it a name".to_string(),
            None => format!("opened {}", self.path.display()),
        });
        if let Some((png, m)) = moment {
            self.take_moment(png, m);
        }
        self.remember();
        self.kept_version = self.doc.version;
        self.offer_kept();
        Ok(())
    }

    /// What earlier runs kept of unsaved edits to the scene in hand (of a
    /// new scene: the last one left without a file), offered (File > Recover
    /// unsaved edits), with a word about it.
    fn offer_kept(&mut self) {
        self.find_left();
        self.recovery = self.kept_of_it();
        let Some((_, when)) = &self.recovery else { return };
        let when = recover::ago(*when);
        self.say(match (self.untitled(), self.desk.left.iter().filter(|l| l.had.is_none()).count()) {
            (false, _) => format!("unsaved edits to this scene were kept {when}: File > Recover unsaved edits brings them back (or discards them)"),
            (true, 0..=1) => format!("a new scene was left unsaved {when}: File > Recover unsaved edits brings it back (or discards it)"),
            (true, n) => format!("{n} new scenes were left unsaved, the last {when}: File > {} has them all", fresh::MENU),
        });
    }

    /// The last copy left of the scene in hand. None of a file in the folder
    /// of kept edits itself.
    fn kept_of_it(&self) -> Option<recover::Kept> {
        if !self.config.keep_edits || self.path.starts_with(recover::dir()) {
            return None;
        }
        self.desk.held.left().into_iter().next()
    }

    /// Keeps the scene's unsaved edits (ui/recover.rs): once they have gone
    /// recover::EVERY seconds without, on a thread (a failure is said when
    /// that is done); `now`: at once, here (the window is closing, or another
    /// scene is to be opened), and an error if they are not kept then.
    fn keep_edits(&mut self, now: bool) -> Result<(), String> {
        // (a write that failed: that version is not held after all)
        let failed = self.keep_failed.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(e) = failed {
            self.kept_version = 0;
            if !now {
                self.say(e);
            }
        }
        // (undone back to what the file has: there is nothing to recover)
        if !self.doc.dirty && self.desk.writes > 0 {
            self.desk.held.forget();
            (self.kept_version, self.desk.writes) = (0, 0);
        }
        if !self.config.keep_edits || !self.doc.dirty {
            return Ok(());
        }
        // (RAY_TEST_KEEP_EVERY=seconds: sooner, and said, for tests)
        let test = std::env::var("RAY_TEST_KEEP_EVERY").ok().and_then(|v| v.parse::<f32>().ok());
        if !now && self.last_keep.elapsed().as_secs_f32() < test.unwrap_or(recover::EVERY) {
            return Ok(());
        }
        // (a look put on since is as much to keep as an edit)
        let look = self.aside();
        // (at the last moment, not on the word of a write that may be under
        // way still, or whose file is gone)
        if self.doc.version == self.kept_version && look == self.desk.kept_look && (!now || self.desk.held.has(self.desk.writes)) {
            return Ok(());
        }
        if !now && test.is_some() {
            eprintln!("test: recover: edits kept {:.1} s after the last time", self.last_keep.elapsed().as_secs_f32());
        }
        // (a frame of a steady recording is not the moment)
        if !now && self.steady.is_some() {
            return Ok(());
        }
        self.kept_version = self.doc.version;
        self.last_keep = Instant::now();
        let mut v = self.doc.v.clone();
        self.view_into(&mut v);
        self.desk.kept_look = look;
        self.desk.writes += 1;
        let look = look.and_then(|a| serde_json::to_string(&a).ok());
        let (mine, nth, failed) = (self.desk.held.mine(), self.desk.writes, self.keep_failed.clone());
        let write = move || {
            let r = serde_json::to_string(&v).map_err(|e| e.to_string()).and_then(|t| mine.write(nth, &(t + "\n"), look.as_deref()).map_err(|e| e.to_string()));
            r.map_err(|e| format!("unsaved edits could not be kept in {}: {e}", recover::dir().display())).inspect_err(|e| eprintln!("ray: {e}"))
        };
        if now {
            return write().inspect_err(|_| self.kept_version = 0);
        }
        std::thread::spawn(move || {
            if let Err(e) = write() {
                *failed.lock().unwrap_or_else(|e| e.into_inner()) = Some(e);
            }
        });
        Ok(())
    }

    /// The window is asked to close with edits that cannot be kept: it stays
    /// the first time, and says so.
    fn stay_open(&mut self, ctx: &egui::Context) {
        if !self.doc.dirty || !ctx.input(|i| i.viewport().close_requested()) || self.desk.close_armed.is_some_and(|t| t.elapsed().as_secs_f32() < 15.0) {
            return;
        }
        if let Err(e) = self.keep_edits(true) {
            self.desk.close_armed = Some(Instant::now());
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.say(format!("{e}. Save them, or close again to lose them"));
        }
    }

    /// File > Discard the kept edits: the copy offered of this scene's
    /// unsaved edits is removed, and any before it is offered. The scene
    /// stays as it is: if the edits were recovered they are the document's
    /// now, with no copy, so the next write (or the window closing) makes one.
    fn discard_kept(&mut self) {
        let Some((copy, _)) = self.recovery.clone() else { return };
        // (an older build does not say that it has them in hand still: it
        // takes this copy for kept, and would close without another)
        if recover::older(&copy) && !self.asked_before(&copy) {
            self.say("an older ray kept these edits, and may have the scene open yet: Discard again to remove them");
            return;
        }
        self.recovery = None;
        self.desk.held.discard(&copy);
        self.kept_version = 0;
        self.find_left();
        self.recovery = self.kept_of_it();
        self.say(match &self.recovery {
            Some((_, when)) => format!("the kept edits are discarded; others, kept {}, are still there", recover::ago(*when)),
            None => "the kept edits are discarded".into(),
        });
    }

    /// File > Recover unsaved edits: the scene as an earlier run left it,
    /// with the edits it had not saved, in place of the one in hand (asked
    /// for twice when this one has unsaved edits of its own). It is the
    /// scene's file that is edited, with unsaved edits; the view and the
    /// settings are as they were.
    pub(super) fn recover_edits(&mut self) -> Result<(), String> {
        let Some(kept) = self.recovery.clone() else {
            self.say("no unsaved edits were kept for this scene");
            return Err("no unsaved edits were kept for this scene".into());
        };
        self.recover(kept)
    }

    /// `recover_edits`, of the copy given: one of this scene's, or of a new
    /// scene that was left without a file, which it then is again.
    pub(super) fn recover(&mut self, (kept, when): recover::Kept) -> Result<(), String> {
        let armed = self.recover_armed.is_some_and(|t| t.elapsed().as_secs_f32() < 4.0);
        if self.doc.dirty && !armed {
            self.recover_armed = Some(Instant::now());
            self.say("unsaved edits: Recover again to replace them with the ones kept");
            return Err("unsaved edits: recover again to replace them".into());
        }
        self.recover_armed = None;
        // (the scene's own file is the one edited, not the copy; the copy
        // stays until the scene is saved)
        let copy = kept.clone();
        let r = self.keep_first().and_then(|_| self.desk.held.take_up(&copy)).and_then(|(held, kept)| {
            let scene = match held.had() {
                Some(file) => fresh::folder(file).join(file.file_name().unwrap_or_default()),
                None if held.unnamed() => fresh::path(&fresh::folder(&self.path)),
                None => self.path.clone(),
            };
            let at = mtime(&scene);
            let (v, _) = crate::scene::read_doc(&kept)?;
            self.open_doc(scene, at, held, v, None).map(|_| kept)
        });
        let kept = match r {
            Ok(kept) => kept,
            Err(e) => {
                // (it may have been moved before it failed)
                if !copy.exists() {
                    self.find_left();
                    self.recovery = self.kept_of_it();
                }
                self.say(format!("recover failed: {e}"));
                return Err(e);
            }
        };
        self.take_aside(looks::Aside::read(&kept));
        let unsaved = self.untitled() || !is_file_of(&self.path, &self.doc.v);
        self.original_on_disk = !unsaved;
        self.doc.set_unsaved(unsaved);
        self.recovery = Some((kept, when));
        // (what it recovered is kept: there is nothing to write until it is edited)
        (self.kept_version, self.desk.kept_look) = (self.doc.version, self.aside());
        self.say(format!("recovered the edits kept {} ({}): save to keep them", recover::ago(when), if unsaved { "not saved yet" } else { "the same as the file" }));
        Ok(())
    }

    /// The scene file in hand goes first in File > Open recent (not the
    /// quick save slot: F9 is the way to it).
    fn remember(&mut self) {
        // (nothing to open yet)
        if !self.untitled() && !same_file(&self.path, &self.quick_save_path()) {
            self.config.remember(&self.path);
        }
    }

    /// Opens a scene picked in File > Open recent; over unsaved edits, when
    /// it is picked a second time.
    fn open_recent(&mut self, path: PathBuf) {
        let armed = self.recent_armed.as_ref().is_some_and(|(p, t)| *p == path && t.elapsed().as_secs_f32() < 6.0);
        if self.doc.dirty && !armed {
            self.say("unsaved edits: pick it (or drop it) again to discard them and open it");
            self.recent_armed = Some((path, Instant::now()));
            return;
        }
        self.recent_armed = None;
        if let Err(e) = self.open(path) {
            self.say(format!("open failed: {e}"));
        }
    }

    /// A screenshot `png` just opened (its scene, view and settings in):
    /// the file it was taken of is the one edited, with unsaved edits if its
    /// scene is not that file's as it is now; the walker back as it stood
    /// (game mode exactly as it was: entered anew, it would guess its height
    /// from the ground), or out of game mode.
    fn take_moment(&mut self, png: &std::path::Path, moment: &serde_json::Value) {
        self.desk.palette = None;
        let unsaved = self.untitled() || !is_file_of(&self.path, &self.doc.v);
        self.original_on_disk = !unsaved;
        self.doc.set_unsaved(unsaved);
        (self.game, self.gun) = (None, None);
        let walker = moment.get("game").and_then(|g| Some((serde_json::from_value::<[f64; 3]>(g.get("feet")?.clone()).ok()?, g.get("height")?.as_f64()?, g.get("frame").and_then(|f| serde_json::from_value::<[[f64; 3]; 3]>(f.clone()).ok()))));
        self.cam.frame = None;
        if let Some((feet, height, frame)) = walker {
            let cam = self.view_cam();
            let g = crate::render::view_query(&self.scene, &cam, &self.settings, |c, regs| game::Game::stand_in(&mut game::Probe::new(c, regs), feet, height, frame));
            self.cam.frame = frame.map(frame_mat);
            self.gun = None;
            self.gun_armed = false;
            self.game_eye = self.cam.exact();
            self.game = Some(g);
        }
        self.say(if self.untitled() { format!("opened {}: a screenshot of a scene that has no file (Save gives it a name)", png.display()) } else { format!("opened {}: a screenshot of {} (saving writes there)", png.display(), self.path.display()) });
    }

    /// P / F12: the 3D view as a PNG, or (Preferences) the whole window as
    /// drawn, which egui hands over a frame later (window_shot).
    fn screenshot(&mut self) {
        if self.config.screenshot_interface {
            self.window_shot = Some((Instant::now(), None));
            return;
        }
        // (while recording: the image as it is; a steady recording holds the
        // view for its own frames)
        if self.recorder.is_some() {
            let Some(img) = &self.shown else { return };
            let rgba: Vec<u8> = img.pixels.iter().flat_map(|c| c.to_array()).collect();
            let size = img.size;
            return self.save_shot(size, &rgba);
        }
        if let Some(st) = &self.steady {
            let wants = st.wants(self.settings.max_samples);
            return self.say(format!("a screenshot is still rendering ({} of {wants} samples)", self.stats.samples.min(wants)));
        }
        // rendered whole, as a steady recording's frame is: at the
        // preferences' size (the view's at full resolution unless set), the
        // scene's clock held, until every pixel has its samples
        let [w, h] = self.config.screenshot_size;
        let (w, h) = if w > 0 && h > 0 { render_size(w as f32, h as f32) } else { render_size(self.view_px.0, self.view_px.1) };
        let (out, text) = self.shot_moment([w, h]);
        let mut st = record::Steady::new(self.config.video_fps, self.config.screenshot_samples, [w, h], Some(1), self.now());
        // (no more than 90% busy, as render_video: the window stays smooth)
        st.load = WHOLE_LOAD;
        self.say(format!("screenshot: rendering {w} x {h}, {} samples a pixel", st.wants(self.settings.max_samples)));
        self.set_steady(st);
        self.still = Some(Still { out, text, posted: None });
    }

    /// The screenshot rendering whole, once its view has every sample: its
    /// pixels written with the moment it was taken at. Meanwhile how far it
    /// has got (and the scene holds still: true).
    fn still_frame(&mut self) -> bool {
        let (Some(still), Some(st)) = (&self.still, &self.steady) else { return false };
        let wants = st.wants(self.settings.max_samples);
        let drawn = still.posted == Some(self.shown_serial) && (self.stats.samples >= wants || !self.stats.traced);
        if !drawn {
            self.say(format!("screenshot: {} of {wants} samples", if still.posted == Some(self.shown_serial) { self.stats.samples.min(wants) } else { 0 }));
            return true;
        }
        let Some(still) = self.still.take() else { return false };
        self.end_steady();
        let done = match &self.shown {
            Some(img) => {
                let rgba: Vec<u8> = img.pixels.iter().flat_map(|c| c.to_array()).collect();
                let size = img.size;
                self.write_shot(&still.out, size, &rgba, &still.text)
            }
            None => Err("no image".into()),
        };
        self.last_still = Some(done);
        false
    }

    /// A screenshot's pixels into the screenshots folder, named after the
    /// scene, with the moment in the picture: the scene as a quick save keeps
    /// it (unsaved edits, the camera exactly, every setting), the file it is
    /// of and the walker. Opened (File > Open, `ray` with the picture), it
    /// all comes back.
    fn save_shot(&mut self, size: [usize; 2], rgba: &[u8]) {
        let (out, text) = self.shot_moment(size);
        let _ = self.write_shot(&out, size, rgba, &text);
    }

    /// Where a screenshot of `size` taken now goes, and the moment it keeps:
    /// its text chunks (keyword, text, compressed).
    fn shot_moment(&self, size: [usize; 2]) -> (PathBuf, Vec<(&'static str, String, bool)>) {
        let stem = self.path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "ray".into());
        let dir = config::expand(&self.config.screenshots);
        let _ = std::fs::create_dir_all(&dir);
        let stamp = record::stamp();
        let out = shot_path(&dir, &stem, &stamp);
        let mut scene = self.doc.v.clone();
        self.view_into(&mut scene);
        let version = env!("CARGO_PKG_VERSION");
        let moment = serde_json::json!({
            "source": std::path::absolute(&self.path).unwrap_or_else(|_| self.path.clone()),
            "unnamed": self.untitled(),
            "taken": stamp,
            "size": size,
            "objects": self.doc.objects().len(),
            "game": self.game.as_ref().map(|g| serde_json::json!({"feet": g.feet_world(), "height": g.height, "frame": g.frame})),
            "version": version,
        });
        // (for people and picture viewers: where it was taken from)
        let (c, p) = (self.cam, self.cam.exact());
        let mut about = format!(
            "ray: {} from ({:.6}, {:.6}, {:.6}) m, yaw {:.2}°, pitch {:.2}°, field of view {:.1}°",
            self.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
            p[0],
            p[1],
            p[2],
            c.yaw.to_degrees(),
            c.pitch.to_degrees(),
            c.fov
        );
        if let Some(g) = &self.game {
            about += &format!("; the walker {} tall", length_text(g.height));
        }
        let scene = serde_json::to_string(&scene).unwrap_or_default();
        let text = vec![(crate::scene::STILL_SCENE, scene, true), (crate::scene::STILL_MOMENT, moment.to_string(), true), ("Description", about, false), ("Software", format!("ray {version}"), false)];
        (out, text)
    }

    /// A screenshot's pixels into `out` with its text chunks; said on screen.
    fn write_shot(&mut self, out: &std::path::Path, size: [usize; 2], rgba: &[u8], text: &[(&'static str, String, bool)]) -> Result<PathBuf, String> {
        let text: Vec<(&str, &str, bool)> = text.iter().map(|(k, t, z)| (*k, t.as_str(), *z)).collect();
        match crate::render::write_png_text(out, size[0], size[1], rgba, &text) {
            Ok(()) => {
                self.say(format!("saved {}", out.display()));
                Ok(out.to_path_buf())
            }
            Err(e) => {
                self.say(format!("screenshot failed: {e}"));
                Err(e)
            }
        }
    }

    /// A screenshot of the whole window: asked for (the frame being drawn is
    /// captured), then saved when egui hands it over, a frame later.
    fn window_shot(&mut self, ctx: &egui::Context) {
        let shot = ctx.input(|i| {
            i.events.iter().find_map(|e| match e {
                egui::Event::Screenshot { image, user_data, .. } if user_data.data.as_ref().is_some_and(|d| d.downcast_ref::<WindowShot>().is_some()) => Some(image.clone()),
                _ => None,
            })
        });
        // (asked again, it may come twice: the first is the one)
        if let Some(image) = shot
            && self.window_shot.take().is_some()
        {
            let rgba: Vec<u8> = image.pixels.iter().flat_map(|c| c.to_array()).collect();
            self.save_shot(image.size, &rgba);
        }
        // asked again until it comes, every third frame and no more than
        // three times a second: a compositor drops a frame now and then, and
        // the request with it (an idle window draws a frame a second: asked
        // again only every 20 frames, with 5 s to come, it was given up on)
        if let Some((since, asked)) = self.window_shot {
            if since.elapsed().as_secs_f32() > 20.0 {
                self.window_shot = None;
                self.say("screenshot failed: the window was not captured");
            } else {
                if asked.is_none_or(|(f, t)| self.frames >= f + 3 && t.elapsed().as_secs_f32() >= 0.3) {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(egui::UserData::new(WindowShot)));
                    self.window_shot = Some((since, Some((self.frames, Instant::now()))));
                }
                ctx.request_repaint();
            }
        }
    }

    /// An emitter is sending copies out.
    fn emitting(&self) -> bool {
        self.doc.objects().iter().any(|o| {
            o.get("type").and_then(serde_json::Value::as_str) == Some("emitter")
                && o.get("disabled").and_then(serde_json::Value::as_bool) != Some(true)
                && o.get("rate").and_then(serde_json::Value::as_f64).unwrap_or(2.0) > 0.0
        })
    }

    /// The compiled object of `objects[top]`.
    fn object_of(&self, top: usize) -> Option<u32> {
        self.scene.objects.iter().position(|o| o.doc_index == top).map(|i| i as u32)
    }

    /// The compiled objects of the one node selected, among those of `scene`
    /// (the one the view shows has others when an object is shown alone),
    /// first and one past the last: a group's members (they are compiled one
    /// after another), or the member a part of which is selected.
    pub(super) fn selected_in(&self, scene: &Scene) -> Option<(u32, u32)> {
        let Selection::Node { top, sub } = &self.sel else { return None };
        // one path leads on from the other
        let along = |a: &[usize]| a.iter().zip(sub).all(|(x, y)| x == y);
        let mut it = scene.objects.iter().enumerate().filter(|(_, o)| o.doc_index == *top && along(&o.path)).map(|(i, _)| i as u32);
        let first = it.next()?;
        Some((first, it.next_back().unwrap_or(first) + 1))
    }

    /// The camera set up for the view (in points) and the ray through `pos`.
    fn view_ray(&self, pos: egui::Pos2) -> (Camera, Vec3) {
        let r = self.view_rect;
        let mut c = self.cam;
        c.setup(r.width().max(1.0) as u32, r.height().max(1.0) as u32);
        (c, c.ray(pos.x - r.left(), pos.y - r.top()))
    }

    /// Whether the view or the scene is changing now (it changed within the
    /// last 150 ms), or the scene is moving by itself (`restless`, unless
    /// the preferences have such a scene drawn whole): its jobs are `live`,
    /// drawn once each at an even pace.
    fn active(&self) -> bool {
        // (a steady recording draws every frame whole)
        self.steady.is_none() && (self.last_change.elapsed().as_secs_f32() < 0.15 || (self.config.smooth_scene_motion && self.restless()))
    }

    /// Whether the scene is moving by itself now: an emitter's copies in
    /// flight, coming or going (within the last 150 ms), or the water
    /// moving, which are no edit and no falling body, but start the image
    /// anew with every step. Not while the scene is held still; and not
    /// for a recompile that is no motion (a flame drawn in full when a drag
    /// is let go).
    fn restless(&self) -> bool {
        self.steady.is_none() && self.paused.is_none() && (self.emitter_moved.elapsed().as_secs_f32() < 0.15 || self.water_moving())
    }

    /// Whether the water is moving: its waves, ripples spreading on it, or
    /// rain falling on and on.
    fn water_moving(&self) -> bool {
        self.waves_moving() || (self.scene.water.is_some() && !self.world.ripples.is_empty()) || self.rain_falling()
    }

    /// Whether rain falls on and on, whether or not anything else moves: in
    /// game mode, with the water animated, and in a video. (It hangs while a
    /// screenshot asked for over the control socket gathers its samples.)
    fn rain_falling(&self) -> bool {
        self.scene.env.rain > 0.0 && (self.settings.animate_water || self.game.is_some() || self.recorder.is_some()) && self.shots.is_empty()
    }

    /// The moment of the rain to draw, by the scene's clock: it falls while
    /// the view or anything in it moves. Once all stands still it hangs where
    /// it was, as in a photograph, and the picture gathers its samples; a
    /// screenshot rendered whole is of that same moment.
    fn rain_moment(&mut self) -> f64 {
        let recording = self.steady.is_some() && self.still.is_none();
        if recording || self.active() || self.restless() {
            self.rain_at = self.now();
        }
        self.rain_at
    }

    /// Whether the view is moving, for "fast while moving" (fewer pixels).
    fn moving(&self) -> bool {
        self.settings.fast_motion && self.active()
    }

    /// The frames a second the window keeps to while something moves: the
    /// rate asked of the moving view, or the display's (60 where the
    /// desktop does not say what it is).
    fn pace_fps(&self) -> f32 {
        match self.settings.motion_fps {
            MotionRate::Fps(n) => n as f32,
            MotionRate::Display | MotionRate::Off => self.display_hz.map_or(display::FALLBACK, display::frame_rate),
        }
        .clamp(10.0, 240.0)
    }

    /// The time between two frames at that rate.
    fn tick(&self) -> std::time::Duration {
        std::time::Duration::from_secs_f32(1.0 / self.pace_fps())
    }

    /// What a moving view's pass may take on the render thread, milliseconds
    /// (None: the resolution while moving is the fixed one).
    fn motion_budget(&self) -> Option<f32> {
        (self.settings.fast_motion && self.settings.motion_fps != MotionRate::Off).then(|| 1000.0 / self.pace_fps() * motion::SHARE)
    }

    /// The fraction of the resolution, each way, a moving view is drawn at:
    /// the settings' fixed one, or with a frame rate to hold what that takes
    /// (never more than the fixed one).
    fn motion_factor(&self) -> f32 {
        let most = self.settings.motion_scale.clamp(0.1, 1.0);
        if self.motion_budget().is_none() {
            return most;
        }
        // (a scene moving by itself, where the frame rate would take the
        // view too far down: the floor, at fewer pictures a second)
        if self.at_floor() {
            return self.paced.fraction(most);
        }
        self.motion.scale.clamp(self.motion.floor().min(most), most)
    }

    /// Whether only the scene is moving, by itself: the view is a moving
    /// one for that alone (the camera and the document are as they were).
    fn self_moving(&self) -> bool {
        self.config.smooth_scene_motion && self.restless() && self.last_change.elapsed().as_secs_f32() >= 0.15
    }

    /// Whether the moving view is drawn at the floor under a scene that
    /// moves by itself, one frame every `self.paced.k` beats.
    fn at_floor(&self) -> bool {
        self.paced.on && self.motion_budget().is_some() && self.self_moving()
    }

    /// The size a moving view is drawn at, for a view of `w` x `h` pixels.
    fn motion_size_of(&self, (w, h): (usize, usize)) -> (usize, usize) {
        let k = self.motion_factor();
        (((w as f32 * k) as usize).max(8), ((h as f32 * k) as usize).max(8))
    }

    /// The scene's clock, seconds (waves, ripples, stars, held keys, the
    /// gravity gun's charge): the wall clock's, except that a steady
    /// recording moves it a frame of the video at a time (and it goes on
    /// from there after).
    fn now(&self) -> f64 {
        match (&self.steady, self.paused) {
            (Some(s), _) => s.t,
            // (held still: the clock where it stopped)
            (None, Some(t)) => t,
            (None, None) => self.clock.elapsed().as_secs_f64() - self.clock_behind,
        }
    }

    /// The camera's clock, seconds: the scene's, but that it runs on while
    /// the scene is held still (Z holds the scene, not the camera). Glides
    /// and keys held over the control socket keep time on it: on the
    /// scene's own they stood still for as long as the scene did. During a
    /// steady recording it moves a frame of the video at a time, as the
    /// scene's.
    pub(super) fn cam_now(&self) -> f64 {
        self.cam_clock.now(self.clock.elapsed().as_secs_f64(), self.steady.as_ref().map(|s| s.t))
    }

    /// Frames are rendered whole from here on (a steady recording, a
    /// screenshot): the camera's clock goes on from where it is, now a
    /// frame of the video at a time.
    fn set_steady(&mut self, st: record::Steady) {
        // (as it reads before, whichever clock it was on)
        let was = self.cam_now();
        self.cam_clock.steady_starts(was, st.t);
        self.steady = Some(st);
    }

    /// Holds the scene still (its clock, emitters and bodies stop where they
    /// are), or lets it go on from there.
    fn pause(&mut self, on: bool) {
        if on == self.paused.is_some() {
            return;
        }
        if on {
            self.paused = Some(self.now());
        } else if let Some(t) = self.paused.take() {
            self.clock_behind = self.clock.elapsed().as_secs_f64() - t;
        }
        self.say(if on { "the scene holds still (Z lets it go on)" } else { "the scene goes on" });
    }

    /// The camera, easing toward a glide's pose: its position too, except
    /// in game mode (the walker moves it; it turns).
    fn glide_step(&mut self) {
        let now = self.cam_now();
        // (a glide whose time is over gives way to the next, which starts
        // where and when it ended)
        while self.glides.len() > 1 && now >= self.glides[0].t0 + self.glides[0].secs as f64 {
            self.glides.pop_front();
        }
        let Some(g) = self.glides.front() else { return };
        let k = ((now - g.t0) as f32 / g.secs.max(1e-3)).clamp(0.0, 1.0);
        let e = if g.linear { k } else { k * k * (3.0 - 2.0 * k) };
        let (place, yaw, pitch, fov) = g.at(e);
        if self.game.is_none()
            && let Some(p) = place
        {
            self.cam.set_exact(p);
        }
        self.cam.yaw = yaw;
        self.cam.pitch = pitch.clamp(-1.55, 1.55);
        self.cam.fov = fov.clamp(5.0, 170.0);
        if k >= 1.0 {
            self.glides.pop_front();
        }
    }

    /// Mouse look: radians per point (narrower views turn slower), and -1 when
    /// the preferences turn up and down the other way.
    fn look_gain(&self) -> (f32, f32) {
        (0.0025 * self.config.look_speed.clamp(0.05, 10.0) * (self.cam.fov / 60.0), if self.config.invert_look { -1.0 } else { 1.0 })
    }

    /// The size the view renders at: a steady recording's frames' (whatever
    /// the window's), else the view's (fewer pixels while moving, with
    /// "fast while moving").
    fn job_size(&self) -> (usize, usize) {
        if let Some(st) = &self.steady {
            return (st.size[0], st.size[1]);
        }
        // (a screenshot asked for over the control socket is of the view
        // whole, moving or not: the picture is what the asker goes by)
        if self.moving() && self.shots.is_empty() { self.motion_size_of(self.render_size) } else { self.render_size }
    }

    /// The camera set up as the render sees it (its pixels: the fractals'
    /// detail follows them; fewer while moving, as post_job renders them),
    /// for what must collide with what is drawn.
    fn view_cam(&self) -> Camera {
        self.cam_at(self.job_size())
    }

    /// The camera as the still view is drawn: the whole resolution, moving
    /// or not. For what is asked of the scene from outside (a ray cast over
    /// the control socket): the answer is as fine whether or not something
    /// happens to be moving in the view.
    pub(super) fn still_cam(&self) -> Camera {
        self.cam_at(self.render_size)
    }

    /// The camera set up for a picture of `w` x `h` pixels (none: the view's).
    fn cam_at(&self, (w, h): (usize, usize)) -> Camera {
        let mut c = self.cam;
        if w > 0 {
            c.setup(w as u32, h as u32);
        } else {
            c.setup(self.view_rect.width().max(1.0) as u32, self.view_rect.height().max(1.0) as u32);
        }
        c
    }

    /// Saves the view as the scene's view `slot` (from 0: in its place if
    /// there is one, else as the next), named `name` (none: as it was, or
    /// by its number). It goes into the document, as any edit. Its number.
    pub(super) fn save_view(&mut self, slot: usize, name: Option<&str>) -> usize {
        let c = self.cam;
        // (the way it looks in the world's terms: a walker on a floor of
        // its own looks in that floor's)
        let (yaw, pitch) = self.level_look();
        let at = slot.min(self.scene.views.len());
        let mut view = serde_json::json!({ "position": c.exact(), "yaw": yaw.to_degrees() as f64, "pitch": pitch.to_degrees() as f64, "fov": c.fov as f64 });
        self.doc.checkpoint(true);
        let views = self.doc.array_mut("views");
        let name = name.map(str::to_string).or_else(|| views.get(at).and_then(|v| v.get("name")).and_then(|n| n.as_str()).map(str::to_string));
        if let Some(n) = name {
            view["name"] = n.into();
        }
        if at < views.len() {
            views[at] = view;
        } else {
            views.push(view);
        }
        self.doc.touch();
        // (compiled now: the view is there to go to at once)
        self.compile();
        self.say(format!("view {} saved (Ctrl+{} comes back to it; it is in the scene, so save the scene to keep it)", at + 1, at + 1));
        at + 1
    }

    /// Goes to the scene's saved view `slot` (from 0): gliding there, the
    /// short way round (at once while the scene is held still: glides are
    /// on its clock). In game mode the walker turns the way the view looks
    /// and stays where it stands, as with any glide.
    pub(super) fn go_to_view(&mut self, slot: usize) -> bool {
        let Some(v) = self.scene.views.get(slot).cloned() else {
            self.say(format!("no view {} saved (Ctrl+Shift+{} saves this one as it)", slot + 1, slot + 1));
            return false;
        };
        let walking = self.game.is_some();
        self.stop_dolly();
        self.level_view();
        self.glides.clear();
        // (at once while a frame is rendered whole: a glide would take the
        // video's frames to get there)
        if self.steady.is_some() {
            if !walking {
                self.cam.set_exact(v.position);
            }
            (self.cam.yaw, self.cam.pitch, self.cam.fov) = (v.yaw, v.pitch, v.fov);
        } else {
            let (pi, tau) = (std::f32::consts::PI, std::f32::consts::TAU);
            let yaw = self.cam.yaw + (v.yaw - self.cam.yaw + pi).rem_euclid(tau) - pi;
            self.glides.push_back(Glide {
                from_pos: self.cam.exact(),
                to_pos: (!walking).then_some(v.position),
                from: [self.cam.yaw, self.cam.pitch, self.cam.fov],
                to: [yaw, v.pitch, v.fov],
                t0: self.cam_now(),
                secs: VIEW_GLIDE_SECS,
                linear: false,
                orbit: None,
                path: Vec::new(),
            });
        }
        self.say(if walking { format!("view {}: {} (the walker looks its way; Tab leaves game mode to go there)", slot + 1, v.name) } else { format!("view {}: {}", slot + 1, v.name) });
        true
    }

    /// A glide round `pivot` by `angle` radians from the pose (`pos`, `yaw`,
    /// `pitch`), the pitch and the field of view ending at `to`, starting at
    /// `t0` and taking `secs`.
    #[allow(clippy::too_many_arguments)]
    fn orbit_glide(pivot: [f64; 3], angle: f32, pos: [f64; 3], from: [f32; 3], to_pitch: f32, to_fov: f32, t0: f64, secs: f32, linear: bool) -> Glide {
        let mut g = Glide { from_pos: pos, to_pos: None, from, to: [from[0], to_pitch.clamp(-1.55, 1.55), to_fov], t0, secs, linear, orbit: Some((pivot, angle)), path: Vec::new() };
        // (where it ends: what a glide queued after it starts from)
        let (place, yaw, pitch, _) = g.at(1.0);
        g.to_pos = place;
        g.to = [yaw, pitch, to_fov];
        g
    }

    /// A glide from the pose `from` through the saved views `views` (their
    /// places in the scene's list) in turn, in one smooth curve, starting at
    /// `t0`; `secs` for all of it (none: TOUR_LEG_SECS a leg). None when
    /// there is nowhere to go (no such views, or only where it starts).
    fn tour_glide(&self, from: Pose, views: &[usize], t0: f64, secs: Option<f32>, linear: bool) -> Option<Glide> {
        let mut knots = vec![from];
        for v in views.iter().filter_map(|&i| self.scene.views.get(i)) {
            let pose: Pose = (v.position, [v.yaw, v.pitch, v.fov]);
            // (already there: not a leg of its own)
            let last = knots.last().unwrap();
            let here = (0..3).all(|n| (last.0[n] - pose.0[n]).abs() < 1e-6) && (last.1[0] - pose.1[0]).abs() < 1e-4 && (last.1[1] - pose.1[1]).abs() < 1e-4;
            if !here {
                knots.push(pose);
            }
        }
        if knots.len() < 2 {
            return None;
        }
        let knots = short_way(knots);
        let (first, last) = (knots[0], *knots.last().unwrap());
        let secs = secs.unwrap_or(TOUR_LEG_SECS * (knots.len() - 1) as f32);
        Some(Glide { from_pos: first.0, to_pos: Some(last.0), from: first.1, to: last.1, t0, secs, linear, orbit: None, path: knots })
    }

    /// View > Views > Fly through them: from where the camera is through
    /// every saved view in turn, in one smooth curve. In game mode there is
    /// no flying: the walker stands where it stands.
    fn fly_through_views(&mut self) -> bool {
        if self.game.is_some() {
            self.say("flying through the views is the camera's: Tab leaves game mode");
            return false;
        }
        self.stop_dolly();
        self.level_view();
        self.glides.clear();
        let all: Vec<usize> = (0..self.scene.views.len()).collect();
        let from: Pose = (self.cam.exact(), [self.cam.yaw, self.cam.pitch, self.cam.fov]);
        let Some(g) = self.tour_glide(from, &all, self.cam_now(), None, false) else {
            self.say("no views to fly through (Ctrl+Shift+1 saves this one)");
            return false;
        };
        self.say(format!("through {} view{} in {:.0} s (a fly key or a drag in the view takes the camera back; F10 records it)", all.len(), if all.len() == 1 { "" } else { "s" }, g.secs));
        self.glides.push_back(g);
        true
    }

    /// File > Record once around: a steady recording of the camera going
    /// once round (go_around), every frame a step of the turn: as many
    /// frames as the turn's seconds at the video's rate, so the video ends
    /// by itself where it began and loops without a seam. At the
    /// preferences' size and samples a frame, nine tenths busy.
    fn record_around(&mut self) {
        let fps = self.config.video_fps.clamp(5, 120);
        let [w, h] = self.config.video_size;
        let size = if w > 0 && h > 0 { video_size(w as f32, h as f32) } else { video_size(self.view_px.0, self.view_px.1) };
        let frames = (AROUND_SECS * fps as f32).round() as u64;
        let mut steady = record::Steady::new(fps, self.config.video_steady_samples, size, Some(frames), self.now());
        steady.load = WHOLE_LOAD;
        match self.start_recording(Some(steady), self.config.video_quality) {
            Ok(path) => {
                self.go_around();
                self.say(format!("recording once around: {frames} frames to {} (it ends by itself; F10 stops it early)", path.display()));
            }
            Err(e) => self.say(format!("cannot record: {e}")),
        }
    }

    /// View > Go once around: the camera goes once round the selection (the
    /// middle of it), or with none what is in the middle of the view, at an
    /// even pace, the view turned to it throughout: a turntable. In game
    /// mode there is no going round: the walker stands where it stands.
    fn go_around(&mut self) {
        if self.game.is_some() {
            self.say("once around is the camera's: Tab leaves game mode");
            return;
        }
        let selected = self.selected_bounds().filter(|b| b.is_finite()).map(|b| b.center());
        let pivot = match selected {
            Some(c) => [c.x as f64, c.y as f64, c.z as f64],
            None => self.orbit_pivot(self.view_rect.center()),
        };
        self.stop_dolly();
        self.level_view();
        self.glides.clear();
        let from = [self.cam.yaw, self.cam.pitch, self.cam.fov];
        self.glides.push_back(Self::orbit_glide(pivot, std::f32::consts::TAU, self.cam.exact(), from, from[1], from[2], self.cam_now(), AROUND_SECS, true));
        self.say(format!("once around {} in {AROUND_SECS:.0} s (a fly key or a drag in the view takes the camera back; F10 records it)", if selected.is_some() { "the selection" } else { "the middle of the view" }));
    }

    /// Takes the scene's saved view `slot` (from 0) out of the list.
    fn remove_view(&mut self, slot: usize) {
        if slot >= self.scene.views.len() {
            return;
        }
        self.doc.checkpoint(true);
        let views = self.doc.array_mut("views");
        if slot < views.len() {
            views.remove(slot);
        }
        self.doc.touch();
        self.compile();
    }

    /// View > Views: the scene's saved views to go to (and to take out),
    /// and this view to save.
    fn views_menu(&mut self, ui: &mut egui::Ui) {
        ui.menu_button("Views", |ui| {
            let views: Vec<String> = self.scene.views.iter().map(|v| v.name.clone()).collect();
            let (mut go, mut remove) = (None, None);
            for (i, name) in views.iter().enumerate() {
                ui.horizontal(|ui| {
                    let keys = if i < 9 { ui.ctx().format_shortcut(&egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, [egui::Key::Num1, egui::Key::Num2, egui::Key::Num3, egui::Key::Num4, egui::Key::Num5, egui::Key::Num6, egui::Key::Num7, egui::Key::Num8, egui::Key::Num9][i])) } else { String::new() };
                    if ui.add(egui::Button::new(format!("{}  {name}", i + 1)).shortcut_text(style::keys(keys))).on_hover_text("Go to this view.").clicked() {
                        go = Some(i);
                    }
                    if icons::tool(ui, Icon::Close, "Remove", false, 20.0).on_hover_text("Take this view out of the list (Ctrl+Z brings it back).").clicked() {
                        remove = Some(i);
                    }
                });
            }
            if !views.is_empty() {
                ui.separator();
            }
            let next = views.len() + 1;
            let keys = if next <= 9 { format!(" (Ctrl+Shift+{next})") } else { String::new() };
            let mut fly = false;
            if views.len() >= 2 {
                fly = ui.button(format!("Fly through them ({:.0} s)", TOUR_LEG_SECS * views.len() as f32)).on_hover_text("From where the camera is through every view in turn, in one smooth curve, three seconds a view: a fly-through of the scene. A fly key or a drag in the view takes the camera back; recorded (F10, steady for a slow scene) it is a video of the tour.").clicked();
                ui.separator();
            }
            if ui.button(format!("Save this view as {next}{keys}")).on_hover_text("Keep the view as it is now, in the scene: where the camera is, the way it looks and its field of view. Ctrl+Shift+1 to 9 saves over a view or adds the next; Ctrl+1 to 9 glides back to one. Save the scene to keep them; a headless render takes one with --view.").clicked() {
                self.save_view(views.len(), None);
                ui.close();
            }
            if let Some(i) = go {
                self.go_to_view(i);
                ui.close();
            }
            if let Some(i) = remove {
                self.remove_view(i);
            }
            if fly {
                self.fly_through_views();
                ui.close();
            }
        });
    }

    /// The point an orbit begun at `at` (in the view) turns about: what is
    /// under it; with nothing there, a point ahead (two seconds' flying).
    fn orbit_pivot(&self, at: egui::Pos2) -> [f64; 3] {
        let (c, d) = self.view_ray(at);
        let t = pick_ray(self.seen(), &c, &self.settings, c.pos, d).map_or(self.speed * 2.0, |p| p.t) as f64;
        let e = self.cam.exact();
        [e[0] + d.x as f64 * t, e[1] + d.y as f64 * t, e[2] + d.z as f64 * t]
    }

    /// The camera upright again (out of a walker's frame), looking the way it
    /// did.
    fn level_view(&mut self) {
        (self.cam.yaw, self.cam.pitch) = self.level_look();
        self.cam.frame = None;
    }

    /// The camera's yaw and pitch in the world's terms (a walker on a floor
    /// of its own looks in that floor's).
    fn level_look(&self) -> (f32, f32) {
        match self.cam.frame {
            Some(m) => game::carry_look(Some(m.m.map(|r| r.to_array().map(f64::from))), None, (self.cam.yaw, self.cam.pitch)),
            None => (self.cam.yaw, self.cam.pitch),
        }
    }

    /// Into game mode: a walker whose eye is where the camera is.
    fn enter_game(&mut self) {
        // (game mode does not draw it, and it would keep the keys)
        self.desk.palette = None;
        // (the walker is in the whole scene: all of it shows)
        if self.isolate.take().is_some() {
            self.isolated = None;
            self.compiled = 0;
        }
        self.stop_dolly();
        self.level_view();
        let cam = self.view_cam();
        let eye = cam.exact();
        let g = crate::render::view_query(&self.scene, &cam, &self.settings, |c, regs| game::Game::enter(&mut game::Probe::new(c, regs), eye));
        if self.game.is_none() {
            self.gun = None;
            self.gun_armed = false;
            self.forget_walker();
        }
        self.cam.set_exact(g.eye());
        // (as the camera holds it: compared with it next frame)
        self.game_eye = self.cam.exact();
        self.game = Some(g);
        (self.gesture, self.hold) = (None, None);
    }

    /// A frame of game mode: the pointer held, the mouse looks, the keys
    /// walk; the camera is the walker's eye. Then the crosshair and how tall
    /// it is.
    fn game_frame(&mut self, ctx: &egui::Context, ui: &egui::Ui, dt: f32) {
        let focused = ctx.input(|i| i.focused);
        if focused && !self.game_grab {
            ctx.send_viewport_cmd(egui::ViewportCommand::CursorGrab(egui::CursorGrab::Locked));
            ctx.send_viewport_cmd(egui::ViewportCommand::CursorVisible(false));
            self.game_grab = true;
        } else if !focused {
            self.game_grab = false;
        }
        if self.cam.exact() != self.game_eye {
            self.enter_game();
        }
        // (the mouse only while the window has the pointer; keys come only
        // to a focused window anyway)
        if focused {
            let raw = ctx.input(|i| i.events.iter().fold(egui::Vec2::ZERO, |a, e| if let egui::Event::MouseMoved(d) = e { a + *d } else { a }));
            let (k, flip) = self.look_gain();
            self.cam.look(-raw.x * k, -raw.y * k * flip);
        }
        // the gravity gun: the left button charges it, letting go fires
        let lmb = ctx.input(|i| i.pointer.button_down(egui::PointerButton::Primary));
        if !lmb {
            self.gun_armed = true;
            if let Some(t0) = self.gun.take() {
                self.gun_fire(((self.now() - t0) as f32 / physics::GUN_CHARGE).min(1.0));
            }
        } else if self.gun_armed && self.gun.is_none() {
            self.gun = Some(self.now());
        }
        self.gun_target = self.gun_aim().is_some_and(|(_, movable)| movable);
        // the middle button: what the crosshair is on becomes the floor
        if ctx.input(|i| i.pointer.button_pressed(egui::PointerButton::Middle))
            && let Some(p) = self.pick_at(self.view_rect.center())
            && let Some(g) = self.game.as_mut()
        {
            let f = |v: Vec3| v.to_array().map(f64::from);
            g.new_floor(f(p.point), f(p.normal), self.scene.gravity as f64);
        }
        // Shift held runs; tapped while moving, it runs on until the keys
        // stop
        let (shift, moving) = ctx.input(|i| (i.modifiers.shift, [egui::Key::W, egui::Key::A, egui::Key::S, egui::Key::D].iter().any(|k| i.key_down(*k))));
        if !moving {
            self.run_on = false;
        } else if shift && !self.shift_was {
            self.run_on = true;
        }
        self.shift_was = shift;
        let run = shift || self.run_on;
        let input = ctx.input(|i| {
            let k = |key: egui::Key| if i.key_down(key) && !i.modifiers.command { 1.0 } else { 0.0 };
            game::Input {
                forward: k(egui::Key::W) - k(egui::Key::S),
                right: k(egui::Key::D) - k(egui::Key::A),
                run,
                jet: i.pointer.button_down(egui::PointerButton::Secondary),
                // (as it goes down, not its repeats: held in the water it
                // kicked thirty times a second)
                jump: i.events.iter().any(|e| matches!(e, egui::Event::Key { key: egui::Key::Space, pressed: true, repeat: false, .. })),
                grow: k(egui::Key::R) - k(egui::Key::F),
                fast: i.modifiers.shift,
            }
        });
        let cam = self.view_cam();
        let look = (self.cam.yaw, self.cam.pitch);
        self.before_walk(look.0, &input, dt);
        let gravity = self.scene.gravity as f64;
        // the water's surface under the walker: its waves and ripples as the
        // frame draws them, so it rides them. A walker smaller than a person
        // rides them as much smaller (the water is drawn as a flat surface
        // with the waves in its shading: a small walker riding full-size
        // waves had its eye dip under it, the view flickering underwater)
        let now = self.now() as f32;
        let wave_time = if self.waves_moving() { now * self.scene.wave_speed } else { 0.0 };
        let (wave_height, ripples) = (self.scene.wave_height, &self.world.ripples);
        let ride = self.game.as_ref().map_or(1.0, |g| (g.height / game::HUMAN).min(1.0)) as f32;
        let surface = self.scene.water.map(|(level, _)| {
            move |x: f64, z: f64| {
                let at = |v: f64| crate::simd::F8::splat(v as f32);
                let (y, _, _) = crate::render::shade::water_surface(now, wave_time, ripples, wave_height, at(x), at(z));
                (level + y.to_array()[0] * ride) as f64
            }
        });
        let water = surface.as_ref().map(|f| f as &dyn Fn(f64, f64) -> f64);
        // (the world changing under a walker at rest ends its rest: the
        // scene compiled anew, an edit or something moving in it, and the
        // water's surface where that moves)
        let stirred = self.game_scene != self.scene_id || (self.scene.water.is_some() && (self.waves_moving() || !self.world.ripples.is_empty()));
        self.game_scene = self.scene_id;
        let Some(g) = self.game.as_mut() else { return };
        if stirred {
            g.stir();
        }
        let was = g.frame;
        {
            let loose = shove::loose(&self.scene, &self.world);
            crate::render::view_query(&self.scene, &cam, &self.settings, |c, regs| g.step(&mut game::Probe::new(c, regs).among(&loose), look, &input, dt as f64, gravity, water));
        }
        // (a new floor turning under it: the view looks where it did, level
        // in the turned frame)
        if g.frame != was {
            (self.cam.yaw, self.cam.pitch) = game::carry_look(was, g.frame, look);
        }
        self.cam.frame = g.frame.map(frame_mat);
        self.cam.set_exact(g.eye());
        self.game_eye = self.cam.exact();
        self.after_walk(look.0, &input);
        self.game_hud(ui);
    }

    /// What the gravity gun points at, in reach: the hit, and whether it can
    /// move (a body already, or an object that is not locked).
    fn gun_aim(&self) -> Option<(crate::render::Pick, bool)> {
        let reach = self.game.as_ref().map_or(physics::GUN_REACH, |g| physics::GUN_REACH.max(15.0 * g.height as f32));
        let p = self.pick_at(self.view_rect.center()).filter(|p| p.t <= reach)?;
        let o = self.seen().objects.get(p.object as usize)?;
        let movable = self.world.find(o.doc_index).is_some() || (o.doc_index < emitter::BASE && !o.locked);
        Some((p, movable))
    }

    /// The gravity gun fires, `charge` 0..1: what is under the crosshair, in
    /// reach, is sent off along the look (harder the longer it was held).
    fn gun_fire(&mut self, charge: f32) {
        self.gun_shot = Some(self.now());
        let Some((p, movable)) = self.gun_aim() else { return };
        if !movable {
            self.say("fixed in place: the gravity gun moves only what can move (not locked)");
            return;
        }
        let top = self.seen().objects[p.object as usize].doc_index;
        let i = match self.world.find(top) {
            Some(i) => i,
            None => match Self::body_for(&self.doc, &self.scene, p.object) {
                Some(b) => {
                    self.world.bodies.push(b);
                    self.world.bodies.len() - 1
                }
                None => return,
            },
        };
        // (one undo step back to where it was)
        self.doc.checkpoint(true);
        self.placed.0.remove(&top);
        let (_, d) = self.view_ray(self.view_rect.center());
        let b = &mut self.world.bodies[i];
        let speed = physics::punt_speed(b.mass, charge);
        b.punt(p.point, d, speed);
        let m = b.mass;
        self.say(format!("gravity gun: {m:.1} kg sent off at {speed:.0} m/s"));
    }

    fn pick_at(&self, pos: egui::Pos2) -> Option<crate::render::Pick> {
        let (c, d) = self.view_ray(pos);
        pick_ray(self.seen(), &c, &self.settings, c.pos, d)
    }

    /// The lens focuses on what is under `pos` in the view (autofocus off:
    /// the distance stays as the camera moves): the plane through that point
    /// that faces the camera. Nothing there: said, and the lens left as it
    /// was. The distance.
    fn focus_at(&mut self, pos: egui::Pos2) -> Option<f32> {
        self.pick_focus = false;
        let (c, d) = self.view_ray(pos);
        let Some(hit) = pick_ray(self.seen(), &c, &self.settings, c.pos, d) else {
            self.say("nothing there to focus on (the sky): the lens stays as it was");
            return None;
        };
        // (the lens's distance is along the way the camera looks, not along
        // this ray: off the middle of the view the ray is the longer)
        let focus = (hit.t * d.dot(c.f)).max(1e-3);
        self.settings.focus = focus;
        self.say(format!("in focus at {} (autofocus is off: Render > Camera)", length_text(focus as f64)));
        Some(focus)
    }

    /// What is under `pos`, and where it was hit: the hit node of the hit
    /// object, or a cloud in front of it.
    fn node_at(&self, pos: egui::Pos2) -> Option<(Place, Vec3)> {
        let (c, d) = self.view_ray(pos);
        let cloud = crate::render::volume::pick(&self.scene, c.pos, d);
        match self.pick_at(pos) {
            Some(p) if cloud.is_none_or(|(t, _)| p.t < t) => {
                let o = &self.seen().objects[p.object as usize];
                let (top, path): (usize, Vec<usize>) = (o.doc_index, o.path.iter().copied().chain(o.node_path(p.node as usize)).collect());
                let place = match self.emitters.find(top) {
                    // an emitted copy: what its emitter sends out
                    Some(c) if self.doc.node(c.emitter, &[0]).is_some() => (c.emitter, vec![0]),
                    Some(c) if c.emitter < self.doc.objects().len() => (c.emitter, vec![]),
                    Some(_) => return None,
                    // (a group's member: its path in the group, then the part hit)
                    None => (top, path),
                };
                Some((place, p.point))
            }
            _ => cloud.map(|(t, top)| ((top, vec![]), c.pos + d * t)),
        }
    }

    /// Selects what is under `pos`, or nothing.
    fn select_at(&mut self, pos: egui::Pos2) {
        self.clicked = self.node_at(pos);
        self.sel = Selection::of(self.clicked.iter().map(|c| c.0.clone()).collect());
    }

    /// A body for compiled object `o` (None when it cannot move).
    fn body_for(doc: &Doc, scene: &Scene, o: u32) -> Option<Body> {
        let ob = scene.objects.get(o as usize)?;
        if ob.locked {
            return None;
        }
        let mut b = physics::body_of(&doc.v, ob.doc_index)?;
        b.obj = Some(o);
        Some(b)
    }

    /// Starts carrying the object under `pos`, if it can move.
    fn carry(&mut self, pos: egui::Pos2) -> bool {
        // (the scene held still: nothing is picked up; the drag looks around)
        if self.paused.is_some() {
            return false;
        }
        let Some(p) = self.pick_at(pos) else { return false };
        let top = self.seen().objects[p.object as usize].doc_index;
        if top >= emitter::BASE {
            return false;
        }
        self.placed.0.remove(&top);
        // a body already in flight is caught again
        let i = match self.world.find(top) {
            Some(i) => i,
            // (its place among the whole scene's objects: the pick's is
            // among those the view shows, others when one is shown alone;
            // taken for the whole scene's, the object shown alone could
            // not be picked up, or another was)
            None => match self.object_of(top).and_then(|o| Self::body_for(&self.doc, &self.scene, o)) {
                Some(b) => {
                    self.world.bodies.push(b);
                    self.world.bodies.len() - 1
                }
                None => return false,
            },
        };
        let body = &mut self.world.bodies[i];
        body.held = true;
        let offset = body.x - p.point;
        if std::env::var_os("RAY_TEST_CARRY").is_some() {
            eprintln!("test: carry: object {top} was picked, the body in hand is object {}'s", body.top);
        }
        self.doc.checkpoint(true);
        // (one of several selected, or a click to select one more that
        // slipped, leaves them selected)
        let more = self.ctx.input(|i| i.modifiers.shift || i.modifiers.command);
        if !(self.sel.several() && (more || self.sel.places().iter().any(|p| p.0 == top))) {
            self.sel = Selection::Node { top, sub: vec![] };
        }
        self.gesture = Some(Gesture::Carry { top, dist: p.t, offset });
        self.charge = None;
        true
    }

    /// Writes the bodies' placements into the document.
    fn place_all(&mut self) {
        if self.world.bodies.is_empty() {
            return;
        }
        let mut doc_moved = false;
        for b in &self.world.bodies {
            let (pos, rot) = b.placement();
            if b.top >= emitter::BASE {
                // an emitted copy: not in the document
                self.emitters.place(b.top, pos, rot);
                continue;
            }
            if let Some(n) = self.doc.node_mut(b.top, &[]).and_then(|n| n.as_object_mut()) {
                n.insert("position".into(), doc::vec3(pos.map(|v| v as f64)));
                n.insert("rotation".into(), doc::vec3(rot.map(|v| v as f64)));
                doc_moved = true;
            }
        }
        if doc_moved {
            self.doc.touch();
        }
    }

    /// Whether stars show and twinkle.
    fn twinkling(&self) -> bool {
        let env = &self.scene.env;
        self.settings.twinkle && (env.sky == crate::scene::Sky::Stars || env.night > 0.0)
    }

    /// Whether the water's waves are moving.
    fn waves_moving(&self) -> bool {
        self.settings.animate_water && self.scene.water.is_some() && self.scene.wave_height > 0.0 && self.scene.wave_speed > 0.0
    }

    /// Sets `top` moving (again), from where it is now and with its current
    /// settings, keeping its speed if it was moving.
    fn refresh_body(&mut self, top: usize) {
        self.placed.0.remove(&top);
        let old = self.world.find(top).map(|i| self.world.bodies.swap_remove(i));
        if self.doc.node(top, &[]).and_then(|n| n.get("locked")).and_then(serde_json::Value::as_bool) == Some(true) {
            return;
        }
        if let Some(mut b) = physics::body_of(&self.doc.v, top) {
            if let Some(o) = old {
                (b.v, b.w) = (o.v, o.w);
            }
            b.obj = self.object_of(top);
            self.world.bodies.push(b);
        }
    }

    /// Sets every object that can move falling (Drop all).
    fn drop_all(&mut self) {
        // (held still, nothing would fall)
        self.pause(false);
        // (one undo step back to where everything stood)
        self.doc.step("drop all");
        self.placed.0.clear();
        for o in 0..self.scene.objects.len() {
            let ob = &self.scene.objects[o];
            if ob.locked || self.world.find(ob.doc_index).is_some() {
                continue;
            }
            if let Some(b) = Self::body_for(&self.doc, &self.scene, o as u32) {
                self.world.bodies.push(b);
            }
        }
        self.say(format!("{} objects falling", self.world.bodies.len()));
    }

    fn physics_step(&mut self, dt: f32) {
        let now = self.now() as f32;
        if self.game.is_none() && self.world.walker.is_some() {
            self.forget_walker();
        }
        self.world.time = now;
        self.world.ripples.retain(|r| r.alive(now));
        let moving = self.waves_moving();
        self.world.waves_moving = moving;
        self.world.wave_time = if moving { now * self.scene.wave_speed } else { 0.0 };
        if let Some(top) = self.wake.take() {
            self.refresh_body(top);
        }
        let n = self.doc.objects().len();
        if self.placed.1 != n {
            self.placed = (Default::default(), n);
        }
        // what a handle is dragging stays out of the physics
        let hold = self.hold.as_ref().map(|(h, _)| h.tops()).unwrap_or_default();
        if !hold.is_empty() {
            self.world.bodies.retain(|b| !hold.contains(&b.top));
        }
        // moving waves carry everything floating in them along, except what
        // was placed by hand
        if moving && let Some((level, _)) = self.scene.water {
            let reach = 0.25 * self.scene.wave_height + 0.2;
            for o in 0..self.scene.objects.len() {
                let ob = &self.scene.objects[o];
                if ob.locked
                    || ob.aabb.min.y > level + reach
                    || ob.aabb.max.y < level - reach
                    || self.world.find(ob.doc_index).is_some()
                    || self.placed.0.contains(&ob.doc_index)
                    || hold.contains(&ob.doc_index)
                {
                    continue;
                }
                let b = if ob.doc_index >= emitter::BASE {
                    self.emitters.wake(&self.doc.v, ob.doc_index).map(|mut b| {
                        b.obj = Some(o as u32);
                        b
                    })
                } else {
                    Self::body_for(&self.doc, &self.scene, o as u32)
                };
                if let Some(b) = b {
                    self.world.bodies.push(b);
                }
            }
        }
        // copies whose body is gone (their object did not compile) rest
        let world = &self.world;
        self.emitters.orphans(|id| world.find(id).is_some());
        if self.world.bodies.is_empty() {
            return;
        }
        // the compiled indices change when the scene recompiles
        for i in 0..self.world.bodies.len() {
            let top = self.world.bodies[i].top;
            self.world.bodies[i].obj = self.object_of(top);
        }
        self.world.bodies.retain(|b| b.obj.is_some());
        // (a frame rendered whole, a video's, moves the scene by exactly its
        // time however long that takes: slowed, the video showed the
        // scene in slow motion)
        self.world.budget = self.steady.is_none().then_some(PHYSICS_A_FRAME);
        let App { world, doc, scene, settings, placed, emitters, .. } = self;
        let scene = scene.clone();
        // a hit sets an object moving (a placed one too, which is then dropped)
        world.step(&scene, settings, dt, &mut |o| {
            let top = scene.objects.get(o as usize)?.doc_index;
            if hold.contains(&top) {
                return None;
            }
            if top >= emitter::BASE {
                let mut b = emitters.wake(&doc.v, top)?;
                b.obj = Some(o);
                return Some(b);
            }
            placed.0.remove(&top);
            Self::body_for(doc, &scene, o)
        });
        self.physics_behind += self.world.let_go;
        // (how much of the clock's time the physics kept up with, eased
        // over about half a second: the status bar says so under 0.9)
        let kept = (1.0 - self.world.let_go / dt.clamp(1e-4, 0.05)).clamp(0.0, 1.0);
        if self.physics_stepped.elapsed().as_secs_f32() > 1.0 {
            self.physics_pace = 1.0;
        }
        self.physics_pace += (kept - self.physics_pace) * 0.06;
        self.physics_stepped = Instant::now();
        if self.steady.is_some() && self.world.let_go > 0.0 {
            eprintln!("ray: the physics let {:.4} s go in a frame rendered whole", self.world.let_go);
        }
        self.place_all();
        for b in self.world.bodies.iter().filter(|b| b.asleep() && b.top >= emitter::BASE) {
            self.emitters.rest(b.top);
        }
        self.world.bodies.retain(|b| !b.asleep());
    }

    /// The carried body, if any.
    fn carried(&mut self) -> Option<&mut Body> {
        let Some(Gesture::Carry { top, .. }) = self.gesture else { return None };
        let i = self.world.find(top)?;
        Some(&mut self.world.bodies[i])
    }

    fn view_input(&mut self, ctx: &egui::Context, resp: &egui::Response, dt: f32) {
        use egui::PointerButton as B;
        let (raw, pointer, scroll, latest, through) = ctx.input(|i| {
            let mut raw = egui::Vec2::ZERO;
            for e in &i.events {
                if let egui::Event::MouseMoved(d) = e {
                    raw += *d;
                }
            }
            // (egui turns the wheel sideways while Shift is down: Shift + wheel
            // is the plain step that goes through walls)
            let w = i.raw_scroll_delta;
            let through = i.modifiers.shift;
            (raw, i.pointer.delta(), if through { w.x + w.y } else { w.y }, i.pointer.latest_pos(), through)
        });
        let motion = if raw != egui::Vec2::ZERO { raw } else { pointer };

        let handles = self.handles();
        let tool = self.tool;
        let on_handle = |p: egui::Pos2| handles.as_ref().and_then(|h| Self::handle_at(h, tool, p));
        // (a click that says what to focus on is not a selection)
        if self.pick_focus {
            if resp.hovered() {
                ctx.set_cursor_icon(egui::CursorIcon::Crosshair);
            }
            if resp.clicked_by(B::Primary)
                && let Some(p) = resp.interact_pointer_pos()
            {
                self.focus_at(p);
            }
        } else if resp.clicked_by(B::Primary)
            && let Some(p) = resp.interact_pointer_pos()
            && on_handle(p).is_none()
        {
            // Shift or Ctrl: one more, or one less (Shift is also how one
            // flies fast: a click on the way selects as ever)
            if ctx.input(|i| (i.modifiers.shift || i.modifiers.command) && !i.modifiers.alt && !FLY_KEYS.iter().any(|k| i.key_down(*k))) {
                self.select_more_at(p);
            } else {
                self.select_at(p);
            }
        }
        if self.gesture.is_none() {
            let origin = ctx.input(|i| i.pointer.press_origin());
            // a handle: move, turn or resize the object
            if resp.drag_started_by(B::Primary)
                && let Some(o) = origin
                && let Some(axis) = on_handle(o)
                && let Some(h) = &handles
            {
                self.grab_handle(h, axis, o);
            }
            if self.gesture.is_none() && resp.drag_started_by(B::Primary) && ctx.input(|i| i.modifiers.alt) {
                // Alt: about the point under the cursor
                self.gesture = Some(Gesture::Orbit(self.orbit_pivot(origin.unwrap_or(self.view_rect.center()))));
            } else if self.gesture.is_none() && resp.drag_started_by(B::Primary) && ctx.input(|i| i.modifiers.command) {
                // Ctrl: a box round what is to be selected
                self.gesture = origin.map(Gesture::Box);
            } else if self.gesture.is_none() && resp.drag_started_by(B::Primary) {
                let carried = origin.is_some_and(|o| self.carry(o));
                if !carried {
                    self.gesture = Some(Gesture::Look);
                }
            } else if self.gesture.is_none() && resp.drag_started_by(B::Secondary) {
                let depth = origin.and_then(|o| self.pick_at(o)).map_or(10.0, |p| p.t);
                let per_point = depth * 2.0 * (self.cam.fov.to_radians() * 0.5).tan() / self.view_rect.height().max(1.0);
                self.gesture = Some(Gesture::Pan(per_point));
            } else if self.gesture.is_none() && resp.drag_started_by(B::Middle) {
                self.gesture = Some(Gesture::Look);
            }
            if matches!(self.gesture, Some(Gesture::Look | Gesture::Orbit(_) | Gesture::Pan(_))) {
                ctx.send_viewport_cmd(egui::ViewportCommand::CursorGrab(egui::CursorGrab::Locked));
                ctx.send_viewport_cmd(egui::ViewportCommand::CursorVisible(false));
            }
        }
        let (mut primary, secondary, any_down) =
            ctx.input(|i| (i.pointer.button_down(B::Primary), i.pointer.button_down(B::Secondary), i.pointer.any_down()));
        let (mut shift, mut ctrl) = ctx.input(|i| (i.modifiers.shift, i.modifiers.command));
        let (mut latest, mut motion) = (latest, motion);
        self.still_held();
        if let Some(t) = &mut self.test_drag
            && self.hold.is_some()
        {
            motion = t.pos - t.prev;
            t.prev = t.pos;
            (latest, primary, shift, ctrl) = (Some(t.pos), t.down, t.shift, t.ctrl);
        }
        match self.gesture {
            Some(Gesture::Look) => {
                let (k, flip) = self.look_gain();
                self.cam.look(-motion.x * k, -motion.y * k * flip);
            }
            Some(Gesture::Orbit(pivot)) => {
                let (k, flip) = self.look_gain();
                self.cam.orbit(pivot, -motion.x * k, -motion.y * k * flip);
            }
            Some(Gesture::Pan(per_point)) => {
                let (c, _) = self.view_ray(self.view_rect.center());
                self.cam.translate(c.u * (motion.y * per_point) - c.r * (motion.x * per_point));
            }
            Some(Gesture::Carry { top, dist, offset }) => {
                let mut dist = dist;
                if scroll != 0.0 {
                    dist = (dist * 1.12f32.powf(scroll.signum())).clamp(0.3, 500.0);
                }
                // up / down arrows: farther / nearer
                let (up, down) = ctx.input(|i| (i.key_down(egui::Key::ArrowUp), i.key_down(egui::Key::ArrowDown)));
                let push = up as i32 as f32 - down as i32 as f32;
                if push != 0.0 {
                    dist = (dist + push * dist.max(1.0) * 1.2 * dt).clamp(0.3, 500.0);
                }
                self.gesture = Some(Gesture::Carry { top, dist, offset });
                // the right button charges a throw; letting go of it throws
                if secondary && self.charge.is_none() {
                    self.charge = Some(Instant::now());
                }
                let pos = latest.unwrap_or(self.view_rect.center());
                let (c, d) = self.view_ray(pos);
                if let Some(b) = self.carried() {
                    b.hold_at(c.pos + d * dist + offset, dt);
                }
                if !secondary && let Some(t0) = self.charge.take() {
                    let charge = (t0.elapsed().as_secs_f32() / physics::CHARGE_TIME).min(1.0);
                    if let Some(b) = self.carried() {
                        b.throw(d, charge);
                        let (m, v) = (b.mass, physics::throw_speed(b.mass, charge));
                        self.say(format!("threw {m:.1} kg at {v:.1} m/s"));
                    }
                    self.gesture = None;
                }
            }
            Some(Gesture::Box(from)) => {
                let to = latest.unwrap_or(from);
                if !primary {
                    self.gesture = None;
                    self.select_box(egui::Rect::from_two_pos(from, to));
                }
            }
            Some(g) => self.drag_handle(g, latest.unwrap_or(self.view_rect.center()), motion, (shift, ctrl)),
            None => {}
        }
        // letting go of a handle leaves the object where it is, floating or not,
        // until it is dropped
        if !primary && let Some((hold, _)) = self.hold.take() {
            self.placed.0.extend(hold.tops());
            self.gesture = None;
        }
        // letting go of the left button drops what is carried
        if let Some(Gesture::Carry { top, .. }) = self.gesture
            && !primary
        {
            if let Some(i) = self.world.find(top) {
                if self.physics {
                    self.world.bodies[i].held = false;
                } else {
                    // without physics on drop it stays where it is let go
                    self.world.bodies.swap_remove(i);
                    self.placed.0.insert(top);
                }
            }
            self.charge = None;
            self.gesture = None;
        }
        if matches!(self.gesture, Some(Gesture::Look | Gesture::Orbit(_) | Gesture::Pan(_))) && !any_down {
            ctx.send_viewport_cmd(egui::ViewportCommand::CursorGrab(egui::CursorGrab::None));
            ctx.send_viewport_cmd(egui::ViewportCommand::CursorVisible(true));
            self.gesture = None;
        }
        // the wheel moves toward (or away from) the point under the cursor
        if resp.hovered() && scroll != 0.0 && !matches!(self.gesture, Some(Gesture::Carry { .. })) {
            let pos = latest.unwrap_or(self.view_rect.center());
            let (c, d) = self.view_ray(pos);
            let notches = (scroll / 50.0).clamp(-4.0, 4.0);
            // each notch takes 15% off the distance to the point under the
            // cursor (or puts it back): finer the nearer, never through it.
            // With Shift (or nothing under the cursor) a step by the fly
            // speed, through whatever is there
            let hit = if through { None } else { pick_ray(self.seen(), &c, &self.settings, c.pos, d) };
            // (what an eased step still has to move counts as moved: the
            // distance is from where the camera is going, so that notches
            // in quick succession stop short of the point as slow ones do)
            let going = (self.dolly[0] * d.x as f64 + self.dolly[1] * d.y as f64 + self.dolly[2] * d.z as f64) as f32;
            let step = match hit {
                Some(p) => wheel_step(p.t, going, notches),
                None => self.speed * 0.3 * notches,
            };
            if self.config.smooth_wheel {
                for (left, v) in self.dolly.iter_mut().zip((d * step).to_array()) {
                    *left += v as f64;
                }
                self.dolly_until = Instant::now() + std::time::Duration::from_secs_f32(DOLLY_SECS * 6.0);
            } else {
                self.cam.translate(d * step);
            }
        }
        self.dolly_step(dt);
    }

    /// Moves the camera a share of what the wheel's eased steps have left:
    /// the same share every moment (63% every DOLLY_SECS), the last of it at
    /// once when the glide's time is up.
    fn dolly_step(&mut self, dt: f32) {
        if self.dolly == [0.0; 3] {
            return;
        }
        let k = if Instant::now() >= self.dolly_until { 1.0 } else { ease_share(dt, DOLLY_SECS) as f64 };
        let step = self.dolly.map(|v| v * k);
        self.cam.translate(Vec3::new(step[0] as f32, step[1] as f32, step[2] as f32));
        self.dolly = if k >= 1.0 { [0.0; 3] } else { std::array::from_fn(|i| self.dolly[i] - step[i]) };
    }

    /// The camera was put somewhere (another scene, a start view, a command):
    /// what the wheel's glide had left is dropped.
    pub(super) fn stop_dolly(&mut self) {
        self.dolly = [0.0; 3];
    }

    /// Where world point `p` is on the screen (None behind the camera).
    fn to_screen(&self, p: Vec3) -> Option<egui::Pos2> {
        let r = self.view_rect;
        let mut c = self.cam;
        c.setup(r.width().max(1.0) as u32, r.height().max(1.0) as u32);
        let d = p - c.pos;
        let z = d.dot(c.f);
        if z < 0.05 {
            return None;
        }
        let (col, row) = ((d.dot(c.r) / z - c.bx) / c.kx, (d.dot(c.u) / z - c.by) / c.ky);
        Some(egui::pos2(r.left() + col, r.top() + row))
    }

    /// Where the node at `at` was last clicked in the view, or another that
    /// is selected with it.
    fn near(&self) -> Option<Vec3> {
        self.clicked.as_ref().filter(|c| self.sel.has(c.0.0, &c.0.1)).map(|c| c.1)
    }

    /// What the handles have hold of with several selected.
    fn grip(&self) -> Option<std::rc::Rc<Grip>> {
        let Selection::Several(places) = &self.sel else { return None };
        let near = self.near();
        let mut last = self.gripped.borrow_mut();
        match &*last {
            Some(g) if g.version == self.doc.version && g.near == near && g.sel == self.sel => g.grip.clone(),
            _ => {
                let grip = Grip::of(self.doc.objects(), places, near).map(std::rc::Rc::new);
                *last = Some(Gripped { version: self.doc.version, sel: self.sel.clone(), near, grip: grip.clone() });
                grip
            }
        }
    }

    /// The selection's handles: arrows along x, y and z from its position (of
    /// several, from the middle of theirs), about 80 points long however far
    /// away it is. A part has them along the axes of what it is in. Terrain,
    /// water and planes have none, nor what is inside a twist or a bend
    /// (`no_handles` says so).
    fn handles(&self) -> Option<Handles> {
        let (origin, axes, rot) = match &self.sel {
            Selection::None => return None,
            Selection::Node { top, sub } => {
                let (at, stand) = several::grabbed(self.doc.objects(), &(*top, sub.clone()), self.near())?.ok()?;
                let r = stand.frame.turned();
                (stand.frame.point(self.position_of(&at)), r, r.mul(self.rotation_of(&at)))
            }
            Selection::Several(_) => {
                let g = self.grip()?;
                (g.middle(), g.frame.turned(), g.frame.turned())
            }
        };
        let axes = AXES.map(|e| axes.apply(e));
        let depth = (origin - self.cam.pos).dot(self.view_ray(self.view_rect.center()).0.f);
        if depth < 0.1 {
            return None;
        }
        let per_point = 2.0 * (self.cam.fov.to_radians() * 0.5).tan() / self.view_rect.height().max(1.0);
        let len = 80.0 * per_point * depth;
        let a = self.to_screen(origin)?;
        // scale handles follow the object's own axes (its sizes are along them)
        let dirs = if self.tool == Tool::Scale { AXES.map(|e| rot.apply(e)) } else { axes };
        let arrows = dirs.map(|e| (a, self.to_screen(origin + e * len).unwrap_or(a)));
        let rings = if self.tool == Tool::Rotate {
            std::array::from_fn(|i| {
                let (u, v) = (axes[(i + 1) % 3], axes[(i + 2) % 3]);
                (0..=64)
                    .filter_map(|k| {
                        let t = k as f32 * std::f32::consts::TAU / 64.0;
                        self.to_screen(origin + (u * t.cos() + v * t.sin()) * len)
                    })
                    .collect()
            })
        } else {
            Default::default()
        };
        Some(Handles { origin, axes, rot, dirs, arrows, rings })
    }

    /// Why the part selected has no handles; none when it has, and for the
    /// ground, which never does.
    fn no_handles(&self) -> Option<String> {
        let Selection::Node { top, sub } = &self.sel else { return None };
        match several::grabbed(self.doc.objects(), &(*top, sub.clone()), None)?.err()? {
            Fixed::Bent(ty) => Some(format!("No handles inside a {ty}: its numbers move this part, and ↑ Parent selects what can be dragged.")),
            Fixed::SentOut => Some("No handles: what an emitter sends out starts at its nozzle, and ↑ Parent selects that.".into()),
        }
    }

    /// Starts dragging handle `axis` of `h`, grabbed at screen point `o`.
    fn grab_handle(&mut self, h: &Handles, axis: usize, o: egui::Pos2) {
        let (c, d) = self.view_ray(o);
        let gesture = match self.tool {
            Tool::Move => closest_on_axis(h.origin, h.axes[axis], c.pos, d).map(|grab| Gesture::Axis { axis, start: h.origin, grab }),
            // (several have no rotation of their own: how far they are turned)
            Tool::Rotate => Some(Gesture::Turn { axis, rot: if self.sel.several() { Mat3::IDENTITY } else { h.rot }, angle: screen_angle(h.arrows[0].0, o), about: None }),
            Tool::Scale => closest_on_axis(h.origin, h.dirs[axis], c.pos, d)
                .filter(|&g| g > 1e-3)
                .map(|grab| Gesture::Size { axis, grab, origin: h.origin, dir: h.dirs[axis] }),
        };
        let Some(gesture) = gesture else { return };
        let objects = self.doc.objects();
        let (hold, note) = match &self.sel {
            Selection::None => return,
            Selection::Node { top, sub } => {
                let Some(Ok((at, stand))) = several::grabbed(objects, &(*top, sub.clone()), self.near()) else { return };
                let Some(node) = self.doc.node(at.0, &at.1).cloned() else { return };
                let note = stand.copies.map(|c| if c == "repeat" { "every copy of the repeat goes with this one" } else { "its image in the mirror goes with it" }.to_string());
                (Hold::One { at, frame: stand.frame, node }, note)
            }
            Selection::Several(places) => {
                let Some(g) = Grip::of(objects, places, self.near()) else { return };
                let note = (g.left > 0).then(|| format!("{} of them stay: the ground, and what is inside a twist or a bend, has no handles", g.left));
                (Hold::Several(g), note)
            }
        };
        // it stops moving on its own while it is placed by hand
        let tops = hold.tops();
        self.world.bodies.retain(|b| !tops.contains(&b.top));
        self.gesture = Some(gesture);
        self.take_hold(hold);
        if let Some(note) = note {
            self.say(note);
        }
    }

    /// What the drag does from here on is a step of its own.
    fn take_hold(&mut self, hold: Hold) {
        if let Hold::Several(g) = &hold {
            let verb = match self.gesture {
                Some(Gesture::Turn { .. }) => "turn",
                Some(Gesture::Size { .. }) => "scale",
                _ => "move",
            };
            let name = format!("{verb} {}", several::said(self.doc.objects(), &g.places()));
            self.doc.step_of(name, &self.sel);
        } else {
            self.doc.checkpoint(true);
        }
        self.hold = Some((hold, self.doc.edits()));
    }

    /// The handle being dragged is let go, with what it has done so far (the
    /// document changed under it: its place in the list may be another
    /// object's).
    fn let_go(&mut self) {
        if let Some((hold, _)) = self.hold.take() {
            self.placed.0.extend(hold.tops());
            self.gesture = None;
        }
    }

    /// Someone may have edited the scene while a handle is dragged: a
    /// command's key, an assistant over the control socket. If that changed
    /// what is held, it is let go: the drag goes by what it was as it was
    /// grabbed, and wrote that back over the edit. If not the drag goes on, as
    /// another step: undone, that edit takes nothing of the drag with it.
    fn still_held(&mut self) {
        let Some((hold, edits)) = &self.hold else { return };
        if self.doc.edits() == *edits {
            return;
        }
        let since = self.doc.edits().wrapping_sub(*edits);
        let (now, was) = (self.doc.objects(), self.doc.before(since).and_then(|v| v.get("objects")).and_then(serde_json::Value::as_array));
        let same = was.is_some_and(|was| was.len() == now.len() && hold.tops().iter().all(|&t| was.get(t).is_some() && was.get(t) == now.get(t)));
        if !same {
            self.let_go();
        } else if let Some((hold, _)) = self.hold.take() {
            self.take_hold(hold);
        }
    }

    /// A frame of a handle's drag: the pointer at `pos`, moved by `motion`,
    /// with Shift and Ctrl. What is held goes where that leads from where it
    /// was grabbed (one free turn after another adds up).
    fn drag_handle(&mut self, g: Gesture, pos: egui::Pos2, motion: egui::Vec2, (shift, ctrl): (bool, bool)) {
        let (c, d) = self.view_ray(pos);
        let App { doc, hold, .. } = self;
        let Some((hold, _)) = hold else { return };
        if hold.places().iter().any(|p| doc.node(p.0, &p.1).is_none_or(|n| !n.is_object())) {
            return self.let_go();
        }
        let mut say = None;
        match g {
            Gesture::Axis { axis, start, grab } => {
                let along = |e: Vec3| closest_on_axis(start, e, c.pos, d).map(|s| s - grab);
                match hold {
                    Hold::One { at, frame, node } => {
                        let Some(s) = along(frame.turned().apply(AXES[axis])) else { return };
                        // (in the numbers it is placed by: those of what it is in)
                        let mut p = vec3_of(node, "position") + AXES[axis] * (s / frame.scale());
                        // Ctrl: on a 10 cm grid
                        if ctrl {
                            p = Vec3::new((p.x * 10.0).round() / 10.0, (p.y * 10.0).round() / 10.0, (p.z * 10.0).round() / 10.0);
                        }
                        let p = several::millimetre(p, frame.scale());
                        if let Some(n) = doc.node_mut(at.0, &at.1).and_then(|n| n.as_object_mut()) {
                            n.insert("position".into(), p);
                        }
                    }
                    Hold::Several(g) => {
                        let e = g.axis(axis).map(|v| v as f32);
                        let Some(s) = along(Vec3::from_array(e)) else { return };
                        // (Ctrl: by steps of 10 cm, each from where it was;
                        // a grid would take them out of their arrangement)
                        let k = if ctrl { 10.0 } else { 1000.0 };
                        g.slide(doc.array_mut("objects"), axis, (s as f64 * k).round() / k);
                    }
                }
            }
            Gesture::Turn { axis, mut rot, angle, mut about } => {
                let (centre, e) = match &*hold {
                    Hold::One { at, frame, .. } => (frame.point(position_in(doc, at)), frame.turned().apply(AXES[axis])),
                    Hold::Several(g) => (g.middle(), Vec3::from_array(g.axis(axis).map(|v| v as f32))),
                };
                let now = self.to_screen(centre).map_or(angle, |o| screen_angle(o, pos));
                if shift || ctrl {
                    // Shift: about the grabbed ring's axis, as the pointer
                    // goes round the centre; Ctrl: so, in steps of 15
                    // degrees from where it was as that began
                    let da = (now - angle + std::f32::consts::PI).rem_euclid(std::f32::consts::TAU) - std::f32::consts::PI;
                    let toward = e.dot(c.f) < 0.0;
                    let (start, turned) = about.unwrap_or((rot, 0.0));
                    let turned = turned + if toward { da } else { -da };
                    let step = 15f32.to_radians();
                    rot = turn(e, if ctrl { (turned / step).round() * step } else { turned }).mul(start);
                    about = Some((start, turned));
                } else {
                    // a trackball: across turns it about the view's up, up and down about its right
                    let k = 0.01;
                    rot = turn(c.u, motion.x * k).mul(turn(c.r, motion.y * k)).mul(rot);
                    about = None;
                }
                let App { doc, hold: Some((hold, _)), gesture, .. } = self else { return };
                match hold {
                    Hold::One { at, frame, .. } => {
                        let local = frame.turned().transpose().mul(rot);
                        if let Some(n) = doc.node_mut(at.0, &at.1).and_then(|n| n.as_object_mut()) {
                            n.insert("rotation".into(), doc::vec3(physics::euler_deg(local).map(|v| (v as f64 * 100.0).round() / 100.0)));
                        }
                    }
                    Hold::Several(g) => g.turn(doc.array_mut("objects"), &several::squared(rot)),
                }
                *gesture = Some(Gesture::Turn { axis, rot, angle: now, about });
            }
            Gesture::Size { axis, grab, origin, dir } => {
                let Some(at) = closest_on_axis(origin, dir, c.pos, d) else { return };
                let f = (at / grab).clamp(0.05, 20.0) as f64;
                match hold {
                    Hold::One { at, node, .. } => {
                        let mut node = node.clone();
                        let Some(n) = node.as_object_mut() else { return };
                        // Shift: along the grabbed axis only, where the shape has sizes per axis
                        let one_axis = shift && stretch(n, axis, f);
                        if !one_axis {
                            let s0 = n.get("scale").and_then(serde_json::Value::as_f64).unwrap_or(1.0);
                            n.insert("scale".into(), ((s0 * f * 1000.0).round() / 1000.0).into());
                        }
                        if shift && !one_axis {
                            let ty = n.get("type").and_then(serde_json::Value::as_str).unwrap_or("this shape").to_string();
                            say = Some(format!("a {ty} scales evenly only (boxes, ellipsoids, clouds, cylinders, cones and spheres stretch)"));
                        }
                        if let Some(slot) = doc.node_mut(at.0, &at.1) {
                            *slot = node;
                        }
                    }
                    Hold::Several(g) => {
                        g.resize(doc.array_mut("objects"), (f * 1000.0).round() / 1000.0);
                        if shift {
                            say = Some("several are resized evenly only: Shift stretches one at a time".into());
                        }
                    }
                }
            }
            _ => return,
        }
        self.doc.touch();
        if let Some(say) = say {
            self.say(say);
        }
    }

    /// Drives RAY_TEST_DRAG: grabs at frame 30, moves over 20 frames, lets go,
    /// and logs the object as the document has it and as compiled.
    fn test_drag_step(&mut self) {
        let Some(mut t) = self.test_drag else { return };
        let f = self.frames;
        match f {
            30 => {
                let Some(h) = self.handles() else { return eprintln!("test: drag: no handles") };
                let ring = &h.rings[t.axis.min(2)];
                let at = if t.tool == Tool::Rotate { ring.get(ring.len() / 8).copied() } else { Some(h.arrows[t.axis.min(2)].1) };
                let Some(at) = at else { return };
                (t.start, t.pos, t.prev, t.down) = (at, at, at, true);
                self.test_drag = Some(t);
                self.grab_handle(&h, t.axis.min(2), at);
                eprintln!("test: drag {} axis {} at {at:?}, gesture {}", t.tool.label(), t.axis, self.gesture.is_some());
            }
            31..=50 => {
                t.pos = t.start + t.delta * ((f - 30) as f32 / 20.0);
                self.test_drag = Some(t);
            }
            51 => {
                t.down = false;
                self.test_drag = Some(t);
            }
            55 | 90 | 150 => {}
            _ => return,
        }
        if matches!(f, 40 | 55 | 90 | 150) {
            // (a line for each that is selected)
            for (top, sub) in self.sel.places() {
                let node = self.doc.node(top, &sub).cloned().unwrap_or_default();
                let keep = ["type", "position", "rotation", "scale", "size", "radius", "radii", "height", "stretch", "profile"];
                let shown: serde_json::Map<_, _> = node.as_object().into_iter().flatten().filter(|(k, _)| keep.contains(&k.as_str())).map(|(k, v)| (k.clone(), v.clone())).collect();
                let compiled = self.scene.objects.iter().find(|o| o.doc_index == top).map(|o| o.aabb.center());
                eprintln!(
                    "test: drag frame {f}: node {}, compiled centre {compiled:?}, gesture {}, body {}, placed {}",
                    serde_json::Value::Object(shown),
                    self.gesture.is_some(),
                    self.world.find(top).is_some(),
                    self.placed.0.contains(&top)
                );
            }
        }
    }

    /// A node's position in the document (in the frame it stands in).
    fn position_of(&self, at: &Place) -> Vec3 {
        position_in(&self.doc, at)
    }

    /// A node's rotation in the document.
    fn rotation_of(&self, at: &Place) -> Mat3 {
        self.doc.node(at.0, &at.1).and_then(|n| n.get("rotation")).and_then(doc::as_vec3).map_or(Mat3::IDENTITY, |r| Mat3::euler_deg(r.map(|v| v as f32)))
    }

    /// The handle (axis) under screen point `p`, if any.
    fn handle_at(h: &Handles, tool: Tool, p: egui::Pos2) -> Option<usize> {
        let dist = |i: usize| match tool {
            Tool::Rotate => h.rings[i].windows(2).map(|w| segment_distance(p, w[0], w[1])).fold(f32::INFINITY, f32::min),
            _ if (h.arrows[i].1 - h.arrows[i].0).length() > 6.0 => segment_distance(p, h.arrows[i].0, h.arrows[i].1),
            _ => f32::INFINITY,
        };
        (0..3).map(|i| (i, dist(i))).filter(|&(_, d)| d < 9.0).min_by(|a, b| a.1.total_cmp(&b.1)).map(|(i, _)| i)
    }

    /// Draws the selected object's handles for the tool (the grabbed or
    /// hovered one brighter) and the tool bar, and while one is dragged the
    /// position, rotation or size.
    fn draw_handles(&mut self, ui: &egui::Ui) {
        self.draw_box(ui);
        let Some(h) = self.handles() else {
            if let Some(why) = self.no_handles() {
                self.tool_note(ui, &why);
            }
            return;
        };
        self.tool_bar(ui);
        let active = match self.gesture {
            None => ui.ctx().pointer_hover_pos().and_then(|p| Self::handle_at(&h, self.tool, p)),
            Some(g) => g.handle_axis(),
        };
        let painter = ui.painter_at(self.view_rect);
        // several: a dot at each, so that what is hidden behind another, or
        // too small for its outline, shows as one of them
        if let Some(g) = self.grip() {
            for p in g.points().into_iter().filter_map(|p| self.to_screen(p)) {
                painter.circle(p, 3.0, style::ACCENT, egui::Stroke::new(1.0, egui::Color32::from_black_alpha(160)));
            }
        }
        let shadow = |w: f32| egui::Stroke::new(w + 2.0, egui::Color32::from_black_alpha(140));
        for i in 0..3 {
            let hot = active == Some(i);
            let c = if hot { AXIS_COLORS[i].gamma_multiply(1.4) } else { AXIS_COLORS[i] };
            let width = if hot { 4.0 } else { 2.5 };
            if self.tool == Tool::Rotate {
                let ring = &h.rings[i];
                if ring.len() < 2 {
                    continue;
                }
                painter.add(egui::Shape::line(ring.clone(), shadow(width)));
                painter.add(egui::Shape::line(ring.clone(), egui::Stroke::new(width, c)));
                painter.text(ring[ring.len() / 8] + egui::vec2(8.0, -8.0), egui::Align2::CENTER_CENTER, AXIS_NAMES[i], egui::FontId::proportional(14.0), c);
                continue;
            }
            let (a, b) = h.arrows[i];
            let v = b - a;
            if v.length() < 6.0 {
                continue;
            }
            painter.line_segment([a, b], shadow(width));
            painter.line_segment([a, b], egui::Stroke::new(width, c));
            let dir = v.normalized();
            let edge = egui::Stroke::new(1.0, egui::Color32::from_black_alpha(160));
            let tip = if self.tool == Tool::Scale {
                // a cube at the end
                painter.rect(egui::Rect::from_center_size(b, egui::vec2(11.0, 11.0)), 1.0, c, edge, egui::StrokeKind::Middle);
                b + dir * 6.0
            } else {
                let side = egui::vec2(-dir.y, dir.x);
                let tip = b + dir * 12.0;
                painter.add(egui::Shape::convex_polygon(vec![tip, b + side * 6.0, b - side * 6.0], c, edge));
                tip
            };
            painter.text(tip + dir * 9.0, egui::Align2::CENTER_CENTER, AXIS_NAMES[i], egui::FontId::proportional(14.0), c);
        }
        painter.circle(h.arrows[0].0, 4.0, egui::Color32::WHITE, egui::Stroke::new(1.0, egui::Color32::BLACK));
        let (Some(g), Some((hold, _))) = (self.gesture, &self.hold) else { return };
        let node = match hold {
            Hold::One { at, .. } => self.doc.node(at.0, &at.1),
            Hold::Several(_) => None,
        };
        let get = |k: &str| node.and_then(|n| n.get(k));
        let text = match g {
            _ if self.sel.several() => self.readout().unwrap_or_default(),
            Gesture::Turn { .. } => {
                let r = get("rotation").and_then(doc::as_vec3).unwrap_or([0.0; 3]);
                format!("rotation x {:.1}°   y {:.1}°   z {:.1}°", r[0], r[1], r[2])
            }
            Gesture::Size { .. } => {
                let scale = get("scale").and_then(serde_json::Value::as_f64).unwrap_or(1.0);
                let size = ["size", "radii", "stretch"].iter().find_map(|k| get(k).and_then(doc::as_vec3));
                match size {
                    Some(v) => format!("scale {scale:.3}   size {:.3} × {:.3} × {:.3}", v[0], v[1], v[2]),
                    None => format!("scale {scale:.3}"),
                }
            }
            _ => {
                // (a part's: the numbers the inspector has)
                let o = node.map_or(h.origin, |n| vec3_of(n, "position"));
                format!("x {:.2}   y {:.2}   z {:.2}", o.x, o.y, o.z)
            }
        };
        painter.text(h.arrows[0].0 + egui::vec2(12.0, 14.0), egui::Align2::LEFT_TOP, text, egui::FontId::monospace(13.0), egui::Color32::WHITE);
    }

    /// A scene that does not compile shows the last one that did: say so over
    /// the view, where it is seen (edits seem to do nothing until it is fixed).
    fn error_banner(&self, ui: &egui::Ui) {
        let Some(e) = &self.error else { return };
        let at = self.view_rect.center_top() + egui::vec2(0.0, 48.0);
        egui::Area::new(egui::Id::new("scene error")).fixed_pos(at).pivot(egui::Align2::CENTER_TOP).order(egui::Order::Foreground).show(ui.ctx(), |ui| {
            egui::Frame::popup(ui.style()).fill(egui::Color32::from_rgb(0x5a, 0x16, 0x16)).show(ui, |ui| {
                ui.set_max_width(self.view_rect.width() * 0.8);
                ui.colored_label(egui::Color32::WHITE, format!("⛔ The scene does not compile, so this is the last one that did: {e}"));
                ui.colored_label(egui::Color32::from_gray(200), "Fix the value, or undo (Ctrl+Z).");
            });
        });
    }

    /// The axes in the view's top right corner: which way x, y and z point
    /// as the camera looks (the far ends dimmer). A click on an end looks
    /// from that side (`look_from`).
    fn draw_axes(&mut self, ui: &egui::Ui) {
        if !self.config.show_axes || self.view_rect.width() < 240.0 || self.view_rect.height() < 200.0 {
            return;
        }
        const COLOURS: [egui::Color32; 3] = [egui::Color32::from_rgb(0xe6, 0x5a, 0x52), egui::Color32::from_rgb(0x7d, 0xc8, 0x55), egui::Color32::from_rgb(0x52, 0x96, 0xe8)];
        let (len, tip) = (30.0, 7.5);
        let centre = self.view_rect.right_top() + egui::vec2(-(len + tip + 12.0), len + tip + 12.0);
        let [f, r, u] = self.cam.basis();
        // the six ends: where on the screen, how far away, which
        let mut ends: Vec<(egui::Pos2, f32, usize, bool)> = (0..6)
            .map(|k| {
                let (axis, plus) = (k / 2, k % 2 == 0);
                let a = AXES[axis] * if plus { 1.0 } else { -1.0 };
                (centre + egui::vec2(a.dot(r), -a.dot(u)) * len, a.dot(f), axis, plus)
            })
            .collect();
        // (the farthest first, so the near ones are drawn over them)
        ends.sort_by(|a, b| b.1.total_cmp(&a.1));
        let p = ui.painter();
        p.circle_filled(centre, len + tip + 4.0, egui::Color32::from_black_alpha(70));
        let mut look = None;
        for (at, _, axis, plus) in ends {
            let name = format!("{}{}", if plus { "" } else { "-" }, ["x", "y", "z"][axis]);
            let resp = ui.interact(egui::Rect::from_center_size(at, egui::Vec2::splat(tip * 2.0 + 2.0)), egui::Id::new(("axis end", axis, plus)), egui::Sense::click());
            let colour = if plus || resp.hovered() { COLOURS[axis] } else { COLOURS[axis].gamma_multiply(0.45) };
            if plus {
                p.line_segment([centre, at], egui::Stroke::new(2.0, colour));
            }
            p.circle_filled(at, if resp.hovered() { tip + 1.0 } else { tip }, colour);
            if plus || resp.hovered() {
                p.text(at, egui::Align2::CENTER_CENTER, &name, egui::FontId::proportional(10.0), egui::Color32::from_black_alpha(230));
            }
            if resp.on_hover_text(format!("Look from {name}: at the selection, or at what is in the middle of the view, from this side.")).clicked() {
                look = Some((axis, plus));
            }
        }
        if let Some((axis, plus)) = look {
            self.look_from(axis, plus);
        }
    }

    /// The camera goes round to look from the side `axis` (0 x, 1 y, 2 z;
    /// `plus`: its positive end) at the selection (the middle of it), or
    /// with none at what is in the middle of the view, as far from it as it
    /// is: a short glide round that point.
    fn look_from(&mut self, axis: usize, plus: bool) {
        if self.game.is_some() {
            return;
        }
        let selected = self.selected_bounds().filter(|b| b.is_finite()).map(|b| b.center());
        let pivot = match selected {
            Some(c) => [c.x as f64, c.y as f64, c.z as f64],
            None => self.orbit_pivot(self.view_rect.center()),
        };
        self.stop_dolly();
        self.level_view();
        self.glides.clear();
        // from +x the camera looks along -x: yaw 90 degrees (0 looks along
        // -z); from above, straight down (as far as the pitch goes)
        let (pi, tau) = (std::f32::consts::PI, std::f32::consts::TAU);
        let side = if plus { 1.0 } else { -1.0 };
        let (yaw, pitch) = match axis {
            0 => (side * pi / 2.0, 0.0),
            1 => (self.cam.yaw, -side * 1.55),
            _ => (if plus { 0.0 } else { pi }, 0.0),
        };
        let turn = (yaw - self.cam.yaw + pi).rem_euclid(tau) - pi;
        let from = [self.cam.yaw, self.cam.pitch, self.cam.fov];
        self.glides.push_back(Self::orbit_glide(pivot, turn, self.cam.exact(), from, pitch, from[2], self.cam_now(), 0.35, false));
    }

    /// Move / Rotate / Scale buttons in the view's corner, while an object
    /// with handles is selected. For a part they say whose handles these
    /// are, with the way to those of what it is in: a click in the view
    /// selects the part under the cursor, and a wheel would be dragged off
    /// by one who means the car.
    fn tool_bar(&mut self, ui: &egui::Ui) {
        let at = self.view_rect.left_top() + egui::vec2(10.0, 10.0);
        let short = |at: &Place| {
            let name = self.doc.node(at.0, &at.1).map(history::name_of).unwrap_or_default();
            if name.chars().count() > 24 { name.chars().take(23).chain(['…']).collect() } else { name }
        };
        let part = match &self.sel {
            Selection::Node { top, sub } if !sub.is_empty() => several::grabbed(self.doc.objects(), &(*top, sub.clone()), self.near()).and_then(Result::ok).map(|(at, _)| (short(&at), at.1.split_last().map(|(_, up)| short(&(at.0, up.to_vec()))))),
            _ => None,
        };
        let mut go_up = false;
        egui::Area::new(egui::Id::new("handle tools")).fixed_pos(at).order(egui::Order::Foreground).show(ui.ctx(), |ui| {
            style::floating(ui).inner_margin(egui::Margin::same(3)).show(ui, |ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                ui.horizontal(|ui| {
                    for (t, icon) in Tool::ALL.into_iter().zip([Icon::Move, Icon::Rotate, Icon::Scale]) {
                        if icons::tool(ui, icon, t.label(), self.tool == t, 30.0).on_hover_text(format!("{} (T). {}", t.label(), t.tip())).clicked() {
                            self.tool = t;
                        }
                    }
                    if let Some((name, up)) = &part {
                        ui.add_space(6.0);
                        ui.label(egui::RichText::new(name).color(egui::Color32::from_gray(0xe0)));
                        if let Some(up) = up {
                            let r = ui.button(format!("in {up}")).on_hover_text(format!("Select {up}: the handles are then its own (Backspace)."));
                            script::mark(ui.ctx(), "select what it is in", r.rect);
                            go_up = r.clicked();
                        }
                        ui.add_space(4.0);
                    }
                });
            });
        });
        if go_up {
            self.run_act(Act::Up);
        }
    }

    /// The throw gauge at the pointer: a ring that fills (and brightens) as the
    /// right button is held, with the speed it will leave at.
    fn charge_gauge(&mut self, ui: &egui::Ui) {
        let Some(t0) = self.charge else { return };
        let pos = ui.ctx().input(|i| i.pointer.latest_pos()).unwrap_or(self.view_rect.center());
        let charge = (t0.elapsed().as_secs_f32() / physics::CHARGE_TIME).min(1.0);
        let mass = self.carried().map_or(1.0, |b| b.mass);
        let p = ui.painter();
        let r = 26.0;
        p.circle_filled(pos, r + 6.0, egui::Color32::from_black_alpha(120));
        p.circle_stroke(pos, r, egui::Stroke::new(4.0, egui::Color32::from_white_alpha(50)));
        let steps = 48;
        let end = charge * std::f32::consts::TAU;
        let pts: Vec<egui::Pos2> = (0..=steps)
            .map(|k| {
                let a = -std::f32::consts::FRAC_PI_2 + end * k as f32 / steps as f32;
                pos + egui::vec2(a.cos(), a.sin()) * r
            })
            .collect();
        let c = crate::render::ramp_rgb(0.45 + 0.55 * charge);
        p.add(egui::Shape::line(pts, egui::Stroke::new(4.0, egui::Color32::from_rgb(c[0], c[1], c[2]))));
        p.text(
            pos + egui::vec2(0.0, r + 14.0),
            egui::Align2::CENTER_CENTER,
            format!("{:.0}%  {:.1} m/s", charge * 100.0, physics::throw_speed(mass, charge)),
            egui::FontId::proportional(13.0),
            egui::Color32::WHITE,
        );
    }

    fn keys(&mut self, ctx: &egui::Context, dt: f32) {
        // (the command palette has them all while it is open)
        let typing = ctx.wants_keyboard_input() || self.desk.palette.is_some();
        if typing {
            return;
        }
        if self.game.is_some() {
            // (the walker's keys are read by game_frame; of the commands only
            // these make sense with the interface gone)
            for act in actions::pressed(ctx) {
                if matches!(act, Act::Game | Act::Headlight | Act::Screenshot | Act::QuickSave | Act::QuickLoad | Act::Record | Act::GetOut | Act::Pause | Act::Deselect | Act::Outline | Act::Sound) {
                    self.run_act(act);
                } else if act == Act::Help
                    && let Some(g) = self.game.as_mut()
                {
                    // (the help window is hidden here: the keys' hint again)
                    g.since = Instant::now();
                }
            }
            if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
                (self.game, self.gun) = (None, None);
            }
            return;
        }
        // Ctrl + arrows nudge the selected object: left / right and away /
        // toward along the world's axis nearest that way in the view, Page
        // Up / Down up and down; 10 cm a press, with Shift a centimetre.
        // (Without Ctrl the arrows look around; Ctrl + Alt + arrows are
        // the desktop's, for its workspaces.)
        // (with Shift first: a press with it would pass for one without,
        // as egui matches keys)
        // (none of what changes the scene while a window to read or to fill
        // in is open: End is pressed there to come to the end of the text)
        let reading = self.help || self.file_dialog.is_some() || self.show_prefs;
        for (extra, step) in [(egui::Modifiers::SHIFT, 0.01f32), (egui::Modifiers::NONE, 0.1)] {
            let m = egui::Modifiers::COMMAND | extra;
            let count = |key: egui::Key| ctx.input_mut(|i| i.count_and_consume_key(m, key)) as i32;
            let (right, away, up) = (
                count(egui::Key::ArrowRight) - count(egui::Key::ArrowLeft),
                count(egui::Key::ArrowUp) - count(egui::Key::ArrowDown),
                count(egui::Key::PageUp) - count(egui::Key::PageDown),
            );
            if (right, away, up) != (0, 0, 0) && !reading {
                self.nudge(right, away, up, step);
            }
        }
        // the clipboard (egui hands Ctrl+C, Ctrl+X and Ctrl+V on as events of
        // their own, the last with the clipboard's text)
        let clips: Vec<egui::Event> = ctx.input(|i| i.events.iter().filter(|e| matches!(e, egui::Event::Copy | egui::Event::Cut | egui::Event::Paste(_))).cloned().collect());
        for e in clips.into_iter().filter(|_| !reading) {
            match e {
                egui::Event::Copy => self.run_act(Act::Copy),
                egui::Event::Cut => self.run_act(Act::Cut),
                egui::Event::Paste(text) => self.paste(&text),
                _ => {}
            }
        }
        let (mut mv, mut look, mut fast, mut slow) = (Vec3::ZERO, (0.0f32, 0.0f32), false, false);
        ctx.input(|i| {
            let k = |key: egui::Key| if i.key_down(key) && !i.modifiers.command { 1.0 } else { 0.0 };
            mv.z = k(egui::Key::W) - k(egui::Key::S);
            mv.x = k(egui::Key::D) - k(egui::Key::A);
            mv.y = k(egui::Key::R) + k(egui::Key::Space) - k(egui::Key::F) - k(egui::Key::C);
            look.0 = k(egui::Key::ArrowLeft) + k(egui::Key::Q) - k(egui::Key::ArrowRight) - k(egui::Key::E);
            look.1 = k(egui::Key::ArrowUp) - k(egui::Key::ArrowDown);
            fast = i.modifiers.shift;
            slow = i.modifiers.alt;
        });
        // the camera taken in hand ends a glide (not keys held over the
        // control socket: those go with its glides)
        // (nor while a frame is rendered whole: a key touched during a
        // long recording would leave the rest of it a still camera)
        if (mv != Vec3::ZERO || look != (0.0, 0.0) || matches!(self.gesture, Some(Gesture::Look | Gesture::Pan(_) | Gesture::Orbit(_)))) && self.held.is_empty() && self.game.is_none() && self.steady.is_none() && !self.glides.is_empty() {
            self.glides.clear();
        }
        let speed = self.speed * if fast { 4.0 } else { 1.0 } * if slow { 0.25 } else { 1.0 };
        if mv != Vec3::ZERO {
            // slow down toward what is ahead, never more than 3 times its
            // distance a second: a wall (or a fractal's crevice) is approached
            // ever more finely and never passed through
            let dir = self.cam.fly_dir(mv).normalize();
            // (the camera as the view sets it up: unset, its pixel angle is 0,
            // and fractals were picked at their finest with a threshold of
            // nothing, missed, and flown through)
            let ahead = pick_ray(self.seen(), &self.view_cam(), &self.settings, self.cam.pos, dir).map_or(f32::INFINITY, |p| p.t);
            let step = (speed * dt).min(ahead * (3.0 * dt).min(0.5));
            self.cam.translate(dir * step);
        }
        if matches!(self.gesture, Some(Gesture::Carry { .. })) {
            // carrying: up / down move it (view_input); left tips it forward, right
            // turns it clockwise as seen from the camera; Shift reverses
            let (left, right, shift) = ctx.input(|i| (i.key_down(egui::Key::ArrowLeft), i.key_down(egui::Key::ArrowRight), i.modifiers.shift));
            let (c, _) = self.view_ray(self.view_rect.center());
            let angle = std::f32::consts::FRAC_PI_2 * dt * if shift { -1.0 } else { 1.0 };
            if let Some(b) = self.carried() {
                if left {
                    b.rotate(-c.r, angle);
                }
                if right {
                    b.rotate(c.f, angle);
                }
            }
        } else if look != (0.0, 0.0) {
            let turn = 1.6 * dt;
            self.cam.look(look.0 * turn, look.1 * turn);
        }
        for act in actions::pressed(ctx).into_iter().filter(|a| !(reading && a.edits())) {
            self.run_act(act);
        }
        let pressed = |key: egui::Key| ctx.input(|i| i.key_pressed(key) && !i.modifiers.command);
        // Esc closes what is open, the help first, then the file window; else it
        // clears the selection (not when it just left a text field or a menu)
        let busy = self.had_focus || egui::Popup::is_any_open(ctx);
        if pressed(egui::Key::Escape) && !busy {
            if self.pick_focus {
                self.pick_focus = false;
                self.say("the lens stays as it was");
            } else if matches!(self.gesture, Some(Gesture::Box(_))) {
                self.gesture = None;
            } else if self.help {
                self.help = false;
            } else if self.file_dialog.is_some() {
                self.file_dialog = None;
            } else if self.show_prefs {
                self.show_prefs = false;
            } else if self.show_env {
                self.show_env = false;
            } else if self.show_library || self.show_modifiers {
                self.show_library = false;
                self.show_modifiers = false;
            } else if self.repeat.is_some() {
                self.repeat = None;
            } else {
                self.sel = Selection::None;
            }
        }
        if pressed(egui::Key::OpenBracket) {
            self.speed = (self.speed / 1.5).max(0.01);
            self.say(format!("fly speed {:.3} m/s", self.speed));
        }
        if pressed(egui::Key::CloseBracket) {
            self.speed = (self.speed * 1.5).min(5000.0);
            self.say(format!("fly speed {:.3} m/s", self.speed));
        }
        // the saved views: Ctrl+Shift+1 to 9 saves this one, Ctrl+1 to 9
        // goes to it (taken before the modes' digits see them)
        let digits = [egui::Key::Num1, egui::Key::Num2, egui::Key::Num3, egui::Key::Num4, egui::Key::Num5, egui::Key::Num6, egui::Key::Num7, egui::Key::Num8, egui::Key::Num9];
        for (slot, key) in digits.into_iter().enumerate() {
            if ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND | egui::Modifiers::SHIFT, key)) {
                // (a saved view is the scene's)
                if !reading {
                    self.save_view(slot, None);
                }
            } else if ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, key)) {
                self.go_to_view(slot);
            }
        }
        let modes = [egui::Key::Num1, egui::Key::Num2, egui::Key::Num3, egui::Key::Num4, egui::Key::Num5, egui::Key::Num6, egui::Key::Num7];
        for (key, mode) in modes.into_iter().zip(Mode::ALL) {
            if pressed(key) {
                self.settings.mode = mode;
                self.say(format!("mode: {}", mode.label()));
            }
        }
    }

    /// Carries out a command (menus, keys and buttons all come here).
    fn run_act(&mut self, act: Act) {
        if !self.can(act) {
            return;
        }
        match act {
            Act::New => self.new_scene(),
            Act::Open => self.file_dialog = Some(FileDialog::new(false, &self.path)),
            Act::Save => self.save_by_hand(),
            Act::QuickSave => {
                let _ = self.quick_save();
            }
            Act::QuickLoad => self.quick_load(),
            Act::SaveAs => self.file_dialog = Some(FileDialog::new(true, &self.path)),
            Act::Revert => {
                let armed = self.revert_armed.is_some_and(|t| t.elapsed().as_secs_f32() < 4.0);
                if self.doc.dirty && !armed {
                    self.revert_armed = Some(Instant::now());
                    self.say("unsaved edits: Revert again to discard them and load the file");
                } else {
                    self.revert_armed = None;
                    self.reload(false);
                }
            }
            Act::Recover => {
                let _ = self.recover_edits();
            }
            Act::Screenshot => self.screenshot(),
            Act::Undo => self.undo(),
            Act::Redo => self.redo(),
            Act::Duplicate => self.duplicate(),
            Act::Delete => self.delete(),
            Act::Copy => self.copy_selection(false),
            Act::Cut => self.copy_selection(true),
            // (the clipboard's text comes with the next frame's input, as
            // Ctrl+V's does: keys() pastes it)
            Act::Paste => self.ctx.send_viewport_cmd(egui::ViewportCommand::RequestPaste),
            Act::DropAll => self.drop_all(),
            Act::Reset => self.reset_scene(),
            Act::Pause => self.pause(self.paused.is_none()),
            Act::Frame => self.frame_selected(),
            Act::StartView => {
                self.cam = crate::start_camera(&self.scene);
                self.stop_dolly();
                self.glides.clear();
            }
            Act::GoAround => self.go_around(),
            Act::GetOut => self.get_out(),
            Act::Panels => {
                let on = !(self.show_scene || self.show_render || self.show_perf);
                self.show_scene = on;
                self.show_render = on;
                self.show_perf = on;
            }
            Act::Heat => self.heat = !self.heat,
            Act::Deselect => self.sel = Selection::None,
            Act::Next => self.sel = self.doc.along(&self.sel, 1),
            Act::Previous => self.sel = self.doc.along(&self.sel, -1),
            Act::Isolate => {
                let mut tops: Vec<usize> = self.sel.places().into_iter().map(|p| p.0).collect();
                tops.sort_unstable();
                tops.dedup();
                self.isolate = if self.isolate.is_none() && !tops.is_empty() { Some((tops, self.doc.objects().len())) } else { None };
                // (compiled anew, which the renderer takes as another scene)
                self.compiled = 0;
                let shown = match &self.isolate {
                    Some((tops, _)) if tops.len() > 1 => format!("only these {} objects show, under the headlight (I: everything again)", tops.len()),
                    Some((tops, _)) => format!("only {} shows, under the headlight (I: everything again)", self.doc.objects().get(tops[0]).map(doc::label).unwrap_or_default()),
                    None => "everything shows again".into(),
                };
                self.say(shown);
            }
            Act::SelectAll => {
                self.sel = Selection::of(several::all(self.doc.objects()));
                self.say(format!("{} selected", several::said(self.doc.objects(), &self.sel.places())));
            }
            Act::Up => {
                let up = |(top, sub): Place| (top, sub.split_last().map_or(vec![], |(_, up)| up.to_vec()));
                self.sel = Selection::of(self.sel.places().into_iter().map(up).collect());
            }
            Act::Group => self.group(),
            Act::TakeApart => self.take_apart(),
            Act::Hide => self.hide_selected(),
            Act::Lock => self.lock_selected(),
            Act::Drop => self.drop_selected(),
            Act::SetDown => self.set_down(),
            Act::Repeat => self.repeat = if self.repeat.is_some() { None } else { Some(self.repeat_of()) },
            Act::Outline => {
                self.config.show_outline = !self.config.show_outline;
                self.say(if self.config.show_outline { "the selection's outline shows" } else { "the selection's outline is hidden (U shows it again)" });
            }
            Act::Preferences => self.show_prefs = !self.show_prefs,
            Act::Game => {
                self.gun = None;
                if self.game.take().is_none() {
                    self.enter_game();
                }
            }
            Act::Record => {
                if self.recorder.is_some() {
                    self.stop_recording();
                } else {
                    // (steady: of the view, at the preferences' size)
                    let steady = self.config.video_steady.then(|| {
                        let [w, h] = self.config.video_size;
                        let size = if w > 0 && h > 0 { video_size(w as f32, h as f32) } else { video_size(self.view_px.0, self.view_px.1) };
                        let mut st = record::Steady::new(self.config.video_fps, self.config.video_steady_samples, size, None, self.now());
                        // (as every frame rendered whole: it ran flat out
                        // until now, for as long as the recording went on)
                        st.load = WHOLE_LOAD;
                        st
                    });
                    if let Err(e) = self.start_recording(steady, self.config.video_quality) {
                        self.say(format!("cannot record: {e}"));
                    }
                }
            }
            Act::RecordAround => self.record_around(),
            Act::Device => {
                self.settings.device = self.settings.device.next();
                self.say(format!("rendering on: {}", self.settings.device.label()));
            }
            Act::Tool => {
                let i = Tool::ALL.iter().position(|&t| t == self.tool).unwrap_or(0);
                self.tool = Tool::ALL[(i + 1) % Tool::ALL.len()];
                self.say(format!("handles: {}", self.tool.label().to_lowercase()));
            }
            Act::Help => self.help = !self.help,
            Act::Palette => {
                self.desk.palette = if self.desk.palette.is_some() { None } else { Some(palette::Palette::default()) };
                self.find_left();
            }
            Act::Library => self.show_library = !self.show_library,
            Act::Modifiers => self.show_modifiers = !self.show_modifiers,
            Act::Headlight => {
                // off keeps the strength it had, for the next time on
                if self.settings.headlight > 0.0 {
                    self.headlight_was = self.settings.headlight;
                    self.settings.headlight = 0.0;
                } else {
                    self.settings.headlight = self.headlight_was;
                }
                self.say(if self.settings.headlight > 0.0 { "headlight: on" } else { "headlight: off" });
            }
            Act::Sound => {
                self.config.sound = !self.config.sound;
                self.say(match (self.config.sound, self.sound.silent_run()) {
                    (true, true) => "sound: on, but this run is silent (--no-sound)",
                    (true, false) => "sound: on",
                    (false, _) => "sound: off",
                });
            }
        }
    }

    /// Whether a command can be carried out now.
    /// A command's name as things stand (a switch says what it will do).
    fn act_name(&self, act: Act) -> String {
        match act {
            Act::Panels if !(self.show_scene || self.show_render || self.show_perf) => "Show panels".into(),
            Act::Pause if self.paused.is_some() => "Resume".into(),
            Act::Undo => self.doc.undo_name().map_or("Undo".into(), |n| format!("Undo {n}")),
            Act::Redo => self.doc.redo_name().map_or("Redo".into(), |n| format!("Redo {n}")),
            Act::Frame if self.sel == Selection::None => "Frame everything".into(),
            Act::Hide if several::all_hidden(self.doc.objects(), &self.sel.places()) => "Show selection".into(),
            Act::Lock if several::all_locked(self.doc.objects(), &self.sel.places()) => "Unlock selection".into(),
            Act::Recover => match &self.recovery {
                Some((_, when)) => format!("Recover unsaved edits ({})", recover::ago(*when)),
                None => actions::get(act).name.into(),
            },
            Act::Record => match &self.recorder {
                Some(r) => format!("Stop recording ({})", record::clock(r.started.elapsed().as_secs_f32())),
                None => actions::get(act).name.into(),
            },
            _ => actions::get(act).name.into(),
        }
    }

    /// Whether what is selected is outlined in the view: not in a frame of
    /// a steady recording, nor in game mode (there is no editing there, and
    /// it lay over what one walked up to), nor with View > Selection
    /// outline off.
    pub(super) fn outline_shows(&self) -> bool {
        self.steady.is_none() && self.game.is_none() && self.config.show_outline
    }

    /// Whether a command that switches something on and off has it on.
    fn act_on(&self, act: Act) -> bool {
        match act {
            Act::Heat => self.heat,
            Act::Outline => self.config.show_outline,
            Act::Isolate => self.isolate.is_some(),
            Act::Headlight => self.settings.headlight > 0.0,
            Act::Library => self.show_library,
            Act::Modifiers => self.show_modifiers,
            Act::Help => self.help,
            Act::Preferences => self.show_prefs,
            Act::Sound => self.config.sound,
            Act::Record => self.recorder.is_some(),
            Act::Pause => self.paused.is_some(),
            Act::Repeat => self.repeat.is_some(),
            _ => false,
        }
    }

    fn can(&self, act: Act) -> bool {
        let node = self.sel != Selection::None;
        match act {
            Act::Undo => self.doc.can_undo(),
            Act::Redo => self.doc.can_redo(),
            Act::Duplicate | Act::Delete | Act::Copy | Act::Cut | Act::Deselect => node,
            Act::Group | Act::Hide | Act::Lock | Act::Drop | Act::SetDown | Act::Repeat => node,
            Act::TakeApart => self.sel.places().iter().any(|(top, sub)| self.doc.node(*top, sub).and_then(|n| n.get("type")).and_then(serde_json::Value::as_str) == Some("group")),
            Act::Up => self.sel.places().iter().any(|(_, sub)| !sub.is_empty()),
            Act::SelectAll => !self.doc.objects().is_empty(),
            Act::Isolate => node || self.isolate.is_some(),
            Act::QuickLoad => self.quick_save_path().exists(),
            Act::Recover => self.recovery.is_some(),
            Act::Revert => !self.untitled(),
            Act::RecordAround => self.recorder.is_none() && self.game.is_none(),
            _ => true,
        }
    }

    /// A menu entry for a command: its name, keys and description; it
    /// closes the menu.
    fn item(&mut self, ui: &mut egui::Ui, act: Act) {
        let a = actions::get(act);
        let keys = actions::keys_text(ui.ctx(), a);
        let button = egui::Button::new(self.act_name(act)).shortcut_text(style::keys(keys)).selected(self.act_on(act));
        if ui.add_enabled(self.can(act), button).on_hover_text(a.tip).on_disabled_hover_text(why_not(act)).clicked() {
            self.run_act(act);
            // a Revert (or Recover) that only asked stays open for the second click
            let asked = (act == Act::New && self.desk.new_armed.is_some()) || (act == Act::Revert && self.revert_armed.is_some()) || (act == Act::Recover && self.recover_armed.is_some());
            if !asked {
                ui.close();
            }
        }
    }

    /// The emitters: send out what they owe, age and fly the copies; new
    /// copies are compiled at once, so their bodies find their objects.
    fn emit_step(&mut self, dt: f32) {
        // (in step with the physics, which takes a twentieth of a second at most a frame)
        let before = self.emitters.version;
        let ch = self.emitters.step(&self.doc.v, dt.min(0.05), self.scene.gravity);
        if self.emitters.version != before {
            self.emitter_moved = Instant::now();
        }
        for id in ch.gone {
            if let Some(i) = self.world.find(id) {
                self.world.bodies.swap_remove(i);
            }
        }
        if ch.spawned {
            self.compile();
        }
        self.world.bodies.extend(ch.bodies);
    }

    /// Puts the scene back as it was opened: every edit and everything the
    /// physics moved (one undo step), the start view.
    fn reset_scene(&mut self) {
        self.doc.step("reset scene");
        self.doc.v = self.original.clone();
        self.doc.touch();
        self.doc.set_unsaved(!self.original_on_disk || self.changed_on_disk);
        self.emitters.clear();
        self.world.bodies.clear();
        self.world.ripples.clear();
        self.physics_behind = 0.0;
        (self.isolate, self.isolated) = (None, None);
        self.placed.0.clear();
        (self.gesture, self.hold) = (None, None);
        self.charge = None;
        self.sel = Selection::None;
        // the start view of the scene as it was opened
        self.compile();
        self.cam = crate::start_camera(&self.scene);
        self.speed = self.scene.camera.speed;
        self.say("scene reset (Ctrl+Z brings the changes back)");
    }

    /// The document changed under the physics (undo, redo, a deletion, a
    /// reload): its bodies go (the emitters' copies keep theirs, from where
    /// they are), and a selection of what is no longer there.
    /// A handle being dragged is let go: it went on writing to what stood in
    /// that place of the list then.
    fn lost_bodies(&mut self) {
        self.let_go();
        self.world.bodies.clear();
        self.forget_walker();
        let copies = self.emitters.bodies_again(&self.doc.v);
        self.world.bodies.extend(copies);
        self.sel = self.sel.there(&self.doc.v);
    }

    fn undo(&mut self) {
        if let Some(back) = self.doc.undo(&self.settings) {
            self.gone_back("undone", back);
            self.look_at_file(false);
        }
    }

    fn redo(&mut self) {
        if let Some(back) = self.doc.redo(&self.settings) {
            self.gone_back("redone", back);
            self.look_at_file(false);
        }
    }

    /// Looks whether the scene's file was changed by another program since it
    /// was read or written here. If so it is loaded, where nothing is lost
    /// by it; else the scene is not what the file holds any more.
    fn look_at_file(&mut self, load: bool) {
        // (a scene that has no file: one that has its name is another's)
        if self.untitled() {
            return;
        }
        let m = mtime(&self.path);
        // (a file taken away: once it is missed twice, as an editor may
        // write it anew under another name first)
        let gone = m.is_none() && self.mtime.is_some();
        let missed = std::mem::replace(&mut self.desk.gone, gone);
        if m == self.mtime || (gone && !missed) {
            return;
        }
        if load && !gone && self.untouched() && self.config.auto_reload {
            self.reload(false);
        } else if !self.changed_on_disk {
            self.unlike_file();
        }
    }

    /// The document went a step back (or on again): the rest follows it, and
    /// what the step was is said.
    fn gone_back(&mut self, how: &str, back: doc::Back) {
        if let Some(p) = &back.picture {
            looks::LOOKS[0].apply(p, &mut self.settings);
        }
        if let Some(sel) = back.sel {
            self.sel = sel;
        }
        if back.scene {
            self.lost_bodies();
            self.placed.0.clear();
        }
        if std::env::var_os("RAY_TEST_INPUT").is_some() {
            eprintln!("test: {how}: {}", back.what);
        }
        self.say(format!("{how}: {}", back.what));
    }

    fn delete(&mut self) {
        if self.sel.several() {
            self.delete_several();
            return;
        }
        let sel = self.sel.clone();
        let next = self.doc.delete(&sel);
        if next != sel {
            self.sel = next;
            self.lost_bodies();
        }
    }

    /// Moves the selected object `step` metres a count: `right` along the
    /// world's horizontal axis nearest the view's right, `away` along the
    /// one nearest the way the view looks, `up` straight up (Ctrl + arrows,
    /// Page Up / Down; with Shift a centimetre). It stays where it is put,
    /// as after a handle's drag. A part goes along the axes of what it is
    /// in, as its handles do, and several go together.
    fn nudge(&mut self, right: i32, away: i32, up: i32, step: f32) {
        let Some((top, sub)) = self.sel.last() else { return };
        let locked = |at: &Place| several::held(self.doc.objects(), at);
        let [f, r, _] = self.cam.basis();
        // the frame's axes nearest up, right and away (the world's: y, and
        // of x and z whichever the direction is nearer)
        let by = |axes: [Vec3; 3]| {
            let nearest = |v: Vec3, not: usize| (0..3).filter(|&i| i != not).max_by(|&a, &b| axes[a].dot(v).abs().total_cmp(&axes[b].dot(v).abs()).then(b.cmp(&a))).unwrap_or(0);
            let u = nearest(Vec3::Y, 3);
            let along = |v: Vec3, i: usize| axes[i] * axes[i].dot(v).signum();
            (along(r, nearest(r, u)) * right as f32 + along(f, nearest(f, u)) * away as f32 + along(Vec3::Y, u) * up as f32) * step
        };
        let (tops, d, stayed) = if let Selection::Several(places) = &self.sel {
            let Some(g) = Grip::of(self.doc.objects(), places, None) else { return self.say("nothing of what is selected can be moved") };
            let all = g.places();
            let free: Vec<Place> = all.iter().filter(|p| !locked(p)).cloned().collect();
            if free.is_empty() {
                return self.say("what is selected is locked (Ctrl+L unlocks it)");
            }
            let d = by(AXES.map(|e| g.frame.turned().apply(e)));
            let stayed = all.len() - free.len() + g.left;
            let moves: Vec<_> = free.iter().map(|p| (p.clone(), d.to_array().map(f64::from))).collect();
            let name = format!("move {}", several::said(self.doc.objects(), &free));
            self.doc.again_of(name, &self.sel);
            several::shift_each(self.doc.array_mut("objects"), &moves);
            self.doc.touch();
            (free.into_iter().map(|p| p.0).collect::<Vec<_>>(), d, stayed)
        } else {
            let at = (top, sub);
            let (at, frame) = if at.1.is_empty() {
                (at, Frame::WORLD)
            } else {
                match several::grabbed(self.doc.objects(), &at, None) {
                    Some(Ok((at, stand))) => (at, stand.frame),
                    _ => return self.say(self.no_handles().unwrap_or_else(|| "this part cannot be moved so".into())),
                }
            };
            if locked(&at) {
                self.say(if at.1.is_empty() { "this object is locked (its inspector unlocks it)" } else { "this part is held in place: what it is in is locked (Ctrl+L unlocks that)" });
                return;
            }
            let turned = frame.turned();
            let d = by(AXES.map(|e| turned.apply(e)));
            let p = self.position_of(&at) + turned.transpose().apply(d) / frame.scale();
            self.doc.again(format!("move {}", self.doc.node(at.0, &at.1).map(history::name_of).unwrap_or_default()));
            let Some(n) = self.doc.node_mut(at.0, &at.1).and_then(|n| n.as_object_mut()) else { return };
            n.insert("position".into(), several::millimetre(p, frame.scale()));
            self.doc.touch();
            (vec![at.0], d, 0)
        };
        // (left where it is put, not falling from there)
        self.world.bodies.retain(|b| !tops.contains(&b.top));
        self.placed.0.extend(tops);
        let along: Vec<String> = [("x", d.x), ("y", d.y), ("z", d.z)].iter().filter(|a| a.1.abs() > 1e-4).map(|(n, v)| format!("{v:+.2} m in {n}")).collect();
        let stayed = if stayed > 0 { format!("; {stayed} stayed: locked, or without handles") } else { String::new() };
        self.say(format!("moved {}{stayed} (Ctrl + arrows, Page Up / Down; with Shift a centimetre)", along.join(", ")));
    }

    fn duplicate(&mut self) {
        if self.sel.several() {
            return self.duplicate_several();
        }
        let sel = self.sel.clone();
        let n = self.doc.objects().len();
        self.sel = self.doc.duplicate(&sel, [0.6, 0.0, 0.6]);
        // (what is falling further down the list has moved on by one: it
        // wrote its place into the object before it)
        if let Selection::Node { top, .. } = self.sel
            && self.doc.objects().len() > n
        {
            self.relisted(&(0..n).map(|i| Some(i + (i >= top) as usize)).collect::<Vec<_>>());
            // (compiled now: the physics drops bodies whose object it cannot
            // find)
            self.compile();
        }
    }

    /// Copies the selected object (or part) to the clipboard, as its JSON;
    /// `cut`: and takes it out of the scene.
    fn copy_selection(&mut self, cut: bool) {
        if self.sel.several() {
            return self.copy_several(cut);
        }
        let Selection::Node { top, sub } = self.sel.clone() else { return };
        let Some(node) = self.doc.node(top, &sub) else { return };
        let name = doc::label(node);
        let Ok(text) = serde_json::to_string_pretty(node) else { return };
        self.ctx.copy_text(text);
        if cut {
            self.delete();
            self.say(format!("cut {name} (Ctrl+V puts it back, here or in another scene)"));
        } else {
            self.say(format!("copied {name} (Ctrl+V adds a copy, here or in another scene)"));
        }
    }

    /// Points the camera at the selected object from a distance that fits it.
    fn frame_selected(&mut self) {
        let b = match self.sel {
            Selection::Node { .. } | Selection::Several(_) => self.selected_bounds(),
            // nothing selected: everything, the ground apart (a plane has
            // no end, and a terrain or a sea would make the rest a dot),
            // unless the ground is all there is
            Selection::None => {
                let ground = |top: usize| matches!(self.doc.objects().get(top).and_then(|n| n.get("type")).and_then(serde_json::Value::as_str), Some("plane" | "terrain" | "water"));
                let all = |with_ground: bool| {
                    let objects = self.scene.objects.iter().filter(|o| with_ground || !ground(o.doc_index)).map(|o| o.aabb);
                    let clouds = self.scene.volumes.iter().map(|v| v.aabb);
                    objects.chain(clouds).filter(|b| b.is_finite()).reduce(|a, b| a.union(b))
                };
                all(false).or_else(|| all(true))
            }
        };
        let Some(b) = b else { return };
        if !b.is_finite() {
            return;
        }
        // (the camera put somewhere: a glide under way is over)
        self.glides.clear();
        let c = b.center();
        let r = b.size().length() * 0.5;
        let dist = r / (self.cam.fov.to_radians() * 0.5).tan() * 1.3;
        let (sy, cy) = self.cam.yaw.sin_cos();
        let (sp, cp) = self.cam.pitch.sin_cos();
        let f = Vec3::new(-sy * cp, sp, -cy * cp);
        self.cam.place(c - f * dist.max(0.5));
        self.stop_dolly();
    }

    /// Out of whatever the camera is inside, or in game mode the walker is
    /// stuck in: to the nearest place with room around it (a tenth of a
    /// second's flying for the camera; the body for the walker, as tall).
    fn get_out(&mut self) {
        let cam = self.view_cam();
        let eye = cam.exact();
        let (who, moved) = if let Some(g) = self.game.as_mut() {
            let moved = crate::render::view_query(&self.scene, &cam, &self.settings, |c, regs| g.get_out(&mut game::Probe::new(c, regs)));
            self.cam.set_exact(g.eye());
            self.game_eye = self.cam.exact();
            ("the walker", moved)
        } else {
            let room = 0.1 * self.speed as f64;
            let to = crate::render::view_query(&self.scene, &cam, &self.settings, |c, regs| game::open_space(&mut game::Probe::new(c, regs), eye, &[[0.0; 3]], room, (1e4 * room).max(1e3)));
            if let Some(p) = to {
                self.cam.set_exact(p);
            }
            ("the camera", to.map(|p| (0..3).map(|i| (p[i] - eye[i]).powi(2)).sum::<f64>().sqrt()))
        };
        match moved {
            Some(m) if m > 0.0 => self.say(format!("got out: {who} moved {} to the nearest open space", length_text(m))),
            Some(_) => self.say(format!("{who} has room around it already: nothing to get out of")),
            None => self.say(format!("no open space near enough for {who} to get out to")),
        }
    }

    /// A new top-level object of type `ty` in front of the camera, on whatever is there.
    fn add_object(&mut self, ty: &str) {
        if ty == "cloud" {
            return self.add_cloud();
        }
        if ty == "flame" {
            return self.add_flame();
        }
        let Some(info) = schema::shape(ty) else { return };
        let Ok(mut node) = serde_json::from_str::<serde_json::Value>(info.new) else { return };
        let (c, d) = self.view_ray(self.view_rect.center());
        let at = match pick_ray(self.seen(), &c, &self.settings, c.pos, d) {
            // (an emitter's nozzle stands on the surface)
            Some(p) if p.t < 40.0 => p.point + p.normal * if ty == "emitter" { 0.12 } else { 0.02 },
            _ => c.pos + d * 5.0,
        };
        if let Some(o) = node.as_object_mut()
            && !matches!(ty, "terrain" | "water" | "plane")
        {
            o.insert("position".into(), doc::vec3([at.x as f64, at.y as f64, at.z as f64]));
        }
        self.sel = self.doc.add_object(node);
        // compiled now: the physics drops bodies whose object it cannot find
        self.compile();
        // let it settle onto the surface
        if self.physics
            && !matches!(ty, "terrain" | "water" | "plane" | "gyroid")
            && let Selection::Node { top, .. } = self.sel
            && let Some(mut b) = physics::body_of(&self.doc.v, top)
        {
            // start just above the surface
            b.x.y += b.radius + 0.05;
            self.world.bodies.push(b);
        }
    }

    /// The checkerboard floor: flat terrain under the camera.
    fn add_floor(&mut self) {
        self.sel = self.doc.add_object(floor([(self.cam.pos.x as f64).round(), (self.cam.pos.z as f64).round()]));
    }

    /// A ready-made light: a small glowing sphere that floats, 4 m ahead.
    fn add_light(&mut self) {
        let (c, d) = self.view_ray(self.view_rect.center());
        let at = c.pos + d * 4.0;
        let r = crate::scene::json::LIGHT_RADIUS;
        let p = [at.x, at.y, at.z].map(|v| (v as f64 * 100.0).round() / 100.0);
        self.sel = self.doc.add_object(serde_json::json!({
            "name": "light",
            "type": "sphere",
            "radius": r,
            "position": p,
            "gravity": false,
            "material": { "color": [1.0, 0.85, 0.6], "emission": [800.0, 680.0, 480.0] }
        }));
    }

    /// A volume cloud 35 m ahead and 10 m up (a cumulus about 13 m across).
    pub(super) fn add_cloud(&mut self) {
        let (c, d) = self.view_ray(self.view_rect.center());
        let flat = Vec3::new(d.x, 0.0, d.z).normalize();
        let flat = if flat.is_finite() { flat } else { Vec3::new(0.0, 0.0, -1.0) };
        let at = c.pos + flat * 35.0 + Vec3::new(0.0, 10.0, 0.0);
        let p = [at.x, at.y, at.z].map(|v| (v as f64 * 10.0).round() / 10.0);
        self.sel = self.doc.add_object(cloud_node(p));
    }

    /// A fractal flame 4 m ahead, at eye height (it floats where it is put).
    pub(super) fn add_flame(&mut self) {
        let (c, d) = self.view_ray(self.view_rect.center());
        let at = c.pos + d * 4.0;
        let p = [at.x, at.y, at.z].map(|v| (v as f64 * 100.0).round() / 100.0);
        self.sel = self.doc.add_object(serde_json::json!({ "name": "flame", "type": "flame", "position": p }));
    }

    fn menu(&mut self, ui: &mut egui::Ui) {
        egui::MenuBar::new().ui(ui, |ui| {
            let file = ui.menu_button("File", |ui| {
                self.item(ui, Act::New);
                self.item(ui, Act::Open);
                self.recent_menu(ui);
                self.item(ui, Act::Save);
                self.item(ui, Act::SaveAs);
                self.item(ui, Act::QuickSave);
                self.item(ui, Act::QuickLoad);
                self.item(ui, Act::Revert);
                // (there only while there is something to recover)
                if self.recovery.is_some() {
                    self.item(ui, Act::Recover);
                    if ui.button("Discard the kept edits").on_hover_text("The unsaved edits kept from an earlier time are not wanted: remove them, and this scene is no longer said to have any. (The scene and its file stay as they are.)").clicked() {
                        self.discard_kept();
                        ui.close();
                    }
                }
                self.left_menu(ui);
                self.item(ui, Act::Preferences);
                ui.checkbox(&mut self.config.auto_reload, "Reload when the file changes")
                    .on_hover_text("Pick up edits made to the JSON in a text editor (only while there are no unsaved edits here).");
                ui.separator();
                self.item(ui, Act::Screenshot);
                ui.checkbox(&mut self.config.screenshot_interface, "Screenshots include the interface")
                    .on_hover_text("Screenshots are the whole window as you see it (panels, menus), not the 3D view alone.");
                if ui.button("Open the screenshots folder").on_hover_text("Where screenshots go (Preferences: a ray folder in your Pictures folder unless set otherwise).").clicked() {
                    let dir = config::expand(&self.config.screenshots);
                    let _ = std::fs::create_dir_all(&dir);
                    open_externally(&std::fs::canonicalize(&dir).unwrap_or(dir));
                    ui.close();
                }
                self.item(ui, Act::Record);
                self.item(ui, Act::RecordAround);
                ui.checkbox(&mut self.config.microphone, "Record the microphone")
                    .on_hover_text("Recordings take in the system's default microphone (Settings > Sound > Input), for narrating. Takes effect at the next recording.");
                let last = self.last_video.as_ref().map(|v| v.0.clone());
                if ui.add_enabled(last.is_some(), egui::Button::new("Play the last recording")).on_hover_text("Open the last video recorded (F10) in the desktop's video player.").clicked()
                    && let Some(p) = last
                {
                    open_externally(&p);
                    ui.close();
                }
                if ui.button("Open the videos folder").on_hover_text("Where recordings go (Preferences: your Videos folder unless set otherwise).").clicked() {
                    let dir = config::expand(&self.config.videos);
                    let _ = std::fs::create_dir_all(&dir);
                    open_externally(&std::fs::canonicalize(&dir).unwrap_or(dir));
                    ui.close();
                }
            });
            self.test_menu(ui, "file", &file.response);
            let edit = ui.menu_button("Edit", |ui| {
                self.item(ui, Act::Undo);
                self.item(ui, Act::Redo);
                ui.separator();
                self.item(ui, Act::Duplicate);
                self.item(ui, Act::Delete);
                self.item(ui, Act::Copy);
                self.item(ui, Act::Cut);
                self.item(ui, Act::Paste);
                ui.separator();
                self.item(ui, Act::SelectAll);
                self.item(ui, Act::Up);
                self.item(ui, Act::Next);
                self.item(ui, Act::Previous);
                self.item(ui, Act::Deselect);
                ui.separator();
                self.item(ui, Act::Group);
                self.item(ui, Act::TakeApart);
                self.item(ui, Act::Hide);
                self.item(ui, Act::Lock);
                let arrange = ui.menu_button("Arrange", |ui| {
                    self.item(ui, Act::Repeat);
                    self.item(ui, Act::SetDown);
                    ui.separator();
                    self.line_up_menu(ui);
                });
                script::mark(ui.ctx(), "Arrange", arrange.response.rect);
                ui.separator();
                self.item(ui, Act::Drop);
                self.item(ui, Act::DropAll);
                self.item(ui, Act::Reset);
                self.item(ui, Act::Pause);
                ui.checkbox(&mut self.physics, "Physics on drop")
                    .on_hover_text("Dropped and newly added objects fall and settle under gravity. Off: they stay where you let go.");
            });
            self.test_menu(ui, "edit", &edit.response);
            ui.menu_button("Add", |ui| self.add_menu(ui));
            let view = ui.menu_button("View", |ui| {
                ui.checkbox(&mut self.show_scene, "Scene panel").on_hover_text("Objects, the inspector and materials (left).");
                ui.checkbox(&mut self.show_render, "Render panel").on_hover_text("Render settings and statistics (right).");
                ui.checkbox(&mut self.show_perf, "Load panel").on_hover_text("CPU, GPU and render time over time (bottom).");
                ui.checkbox(&mut self.config.show_axes, "Axes").on_hover_text("Which way x, y and z point, in the view's corner: a click on one looks at the selection (or the middle of the view) from that side.");
                self.item(ui, Act::Game);
                if ui.add(egui::Button::new("Environment…").selected(self.show_env)).on_hover_text("The scene's sun, sky, fog, colours and gravity, in a window of their own.").clicked() {
                    self.show_env = !self.show_env;
                    ui.close();
                }
                self.item(ui, Act::Panels);
                self.item(ui, Act::Library);
                self.item(ui, Act::Modifiers);
                ui.separator();
                self.item(ui, Act::Frame);
                self.item(ui, Act::StartView);
                self.item(ui, Act::GoAround);
                self.views_menu(ui);
                self.item(ui, Act::GetOut);
                ui.separator();
                ui.menu_button("Render mode", |ui| {
                    for (k, m) in Mode::ALL.into_iter().enumerate() {
                        if ui.add(egui::Button::selectable(self.settings.mode == m, m.label()).shortcut_text(style::keys(format!("{}", k + 1)))).clicked() {
                            self.settings.mode = m;
                            ui.close();
                        }
                    }
                });
                self.item(ui, Act::Device);
                self.item(ui, Act::Tool);
                self.item(ui, Act::Heat);
                self.item(ui, Act::Outline);
                self.item(ui, Act::Isolate);
                self.item(ui, Act::Headlight);
                self.item(ui, Act::Sound);
            });
            self.test_menu(ui, "view", &view.response);
            ui.menu_button("Help", |ui| {
                self.item(ui, Act::Palette);
                ui.separator();
                for (tab, name, tip) in [
                    (help::Tab::Shapes, "Shapes", "Every shape type and its parameters."),
                    (help::Tab::Materials, "Materials", "Material settings, the patterns and lights."),
                    (help::Tab::Controls, "Controls", "Mouse and keyboard."),
                ] {
                    let keys = actions::keys_text(ui.ctx(), actions::get(Act::Help));
                    let b = egui::Button::new(name).shortcut_text(style::keys(if tab == help::Tab::Shapes { keys } else { String::new() }));
                    if ui.add(b).on_hover_text(tip).clicked() {
                        help::show_tab(ui.ctx(), tab);
                        self.help = true;
                        ui.close();
                    }
                }
            });
            ui.separator();
            // the scene's quick actions
            let held = self.paused.is_some();
            for (act, icon) in [(Act::DropAll, Icon::Drop), (Act::Reset, Icon::Reset), (Act::Pause, if held { Icon::Play } else { Icon::Pause }), (Act::Game, Icon::Walk)] {
                let a = actions::get(act);
                let keys = actions::keys_text(ui.ctx(), a);
                let tip = if keys.is_empty() { a.tip.to_string() } else { format!("{} ({keys})", a.tip) };
                // (a switch that is on shows it: the scene held still)
                let on = self.act_on(act) && act == Act::Pause;
                if icons::button(ui, icon, &self.act_name(act), on).on_hover_text(tip).clicked() {
                    self.run_act(act);
                }
            }
            ui.separator();
            let name = self.path.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default();
            let (name, tip) = match (self.untitled(), self.doc.dirty) {
                (true, _) if self.desk.held.had().is_some() => (name, "Its file is gone: Ctrl+S asks for its name."),
                (true, _) => ("new scene".to_string(), "It has no file yet: Ctrl+S asks for its name."),
                (_, true) => (name, "Unsaved edits (Ctrl+S saves)."),
                _ => (name, "Saved."),
            };
            if self.doc.dirty {
                ui.label(egui::RichText::new(format!("{name} ●")).font(style::strong(13.0)).color(ui.visuals().strong_text_color())).on_hover_text(tip);
            } else {
                ui.label(name).on_hover_text(tip);
            }
            if self.changed_on_disk {
                ui.colored_label(style::WARN, "changed on disk")
                    .on_hover_text("The file changed outside ray since it was opened or saved here. File > Revert loads it (losing the scene as it is here); Save writes over it.");
            }
            if let Some(e) = &self.error {
                ui.colored_label(style::ERROR, format!("⛔ {e}"));
            }
            // what the view is doing, at the right end (where there is room
            // for it: a narrow window's menu bar is full already)
            if ui.available_width() > 330.0 {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    self.view_status(ui);
                    if self.paused.is_some() {
                        ui.label(egui::RichText::new("held still").color(style::ACCENT)).on_hover_text("The scene is held still (Edit > Resume, or Z, lets it go on): its emitters, falling objects and waves wait.");
                    }
                });
            }
        });
    }

    /// RAY_TEST_MENU=file | edit | view: that menu open from frame 20 on
    /// (tests look at it in the capture).
    fn test_menu(&self, ui: &egui::Ui, name: &str, button: &egui::Response) {
        if self.frames == 20 && std::env::var("RAY_TEST_MENU").is_ok_and(|v| v == name) {
            egui::Popup::open_id(ui.ctx(), egui::Popup::default_response_id(button));
        }
    }

    /// File > Open recent: the scenes last opened or saved, the latest
    /// first, but for the one open now and those whose files are gone.
    fn recent_menu(&mut self, ui: &mut egui::Ui) {
        let here = std::fs::canonicalize(&self.path).ok();
        let list: Vec<PathBuf> = self.config.recent.iter().map(PathBuf::from).filter(|p| Some(p) != here.as_ref() && p.exists()).collect();
        let mut pick = None;
        ui.add_enabled_ui(!list.is_empty(), |ui| {
            ui.menu_button("Open recent", |ui| {
                for p in &list {
                    let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                    // (its folder beside it: two scenes may share a name)
                    let dir = p.parent().map(config::tilde).unwrap_or_default();
                    let tip = format!("{}\n{}", p.display(), if self.doc.dirty { "Unsaved edits to this scene would be lost: it asks a second time." } else { "Open this scene." });
                    if ui.add(egui::Button::new(name).shortcut_text(style::keys(dir))).on_hover_text(tip).clicked() {
                        pick = Some(p.clone());
                        ui.close();
                    }
                }
                ui.separator();
                if ui.button("Forget these").on_hover_text("Empty this list (the scenes stay where they are).").clicked() {
                    self.config.recent.clear();
                    ui.close();
                }
            })
            .response
            .on_disabled_hover_text("No other scene opened or saved yet.");
        });
        if let Some(p) = pick {
            self.open_recent(p);
        }
    }

    /// The view's state in a few words, at the right of the menu bar: while
    /// it moves, the images a second and their size; standing, the samples
    /// gathered, as a bar until it has them all.
    fn view_status(&self, ui: &mut egui::Ui) {
        let weak = ui.visuals().weak_text_color();
        let st = &self.stats;
        let (w, h) = self.render_size;
        // (flames shown as quick drafts while they are drawn in full, a
        // scene just opened or a slider let go: said once that takes a
        // moment, where the bar has room, so that a picture a little out
        // of focus is known to be on its way to a sharp one)
        if self.scene.drafts > 0 && self.full_flames.as_ref().is_some_and(|f| f.since.elapsed().as_secs_f32() > 0.4) && ui.available_width() > 460.0 {
            let n = self.scene.drafts;
            ui.label(egui::RichText::new(format!("drawing {n} flame{}", if n == 1 { "" } else { "s" })).color(style::QUANTITY)).on_hover_text(
                "Fractal flames show as quick drafts (half the resolution, a little out of focus) while they are drawn in full: a scene just opened, a slider let go. They sharpen by themselves when that is done; a screenshot or a video waits for it. Preferences > Performance > draft flames first turns drafts off.",
            );
        }
        // (the physics running slow: it has ten milliseconds of each frame,
        // and with hundreds of bodies in motion it lets the rest of the
        // frame's time go. Nothing else says why things fall as through
        // syrup)
        if self.physics_pace < 0.9 && self.physics_stepped.elapsed().as_secs_f32() < 0.3 && ui.available_width() > 460.0 {
            ui.label(egui::RichText::new(format!("physics at {:.0}% speed", self.physics_pace * 100.0)).color(style::WARN)).on_hover_text(
                "So many bodies are in motion that the physics cannot keep up with the clock: it has ten milliseconds of each frame, the simulation runs slow for the rest, and the window keeps its rate. A video rendered a frame at a time (a steady recording, Record once around) takes every step and plays at full speed.",
            );
        }
        if self.active() && self.view_fps > 0.0 {
            let (mw, mh) = self.job_size();
            let size = if (mw, mh) == (w, h) { format!("{w} × {h}") } else { format!("{mw} × {mh} of {w} × {h}") };
            // (the scene alone is moving: it will not stop by itself, and
            // the picture stays less sharp until it is held still)
            // (where the bar has room for it: in a narrow window the hover
            // text says it)
            let own = if self.self_moving() && (mw, mh) != (w, h) && ui.available_width() > 460.0 { " · the scene moves (Z holds it)" } else { "" };
            ui.label(egui::RichText::new(format!("{:.0} fps · {size}{own}", self.view_fps)).color(ui.visuals().text_color())).on_hover_text(
                "The view or the scene is moving: images a second, and the pixels each is drawn at. With a frame rate to hold (Render > While moving > frame rate), a moving view is drawn at as many pixels as fit in a frame's time, and whole again when it stops. A scene that keeps moving by itself (a fountain running, a sea's waves) stays so until it is held still (Z, the ⏸ button), or always whole with Preferences > smooth scene motion off; it is not drawn at under a third of the resolution for long, but at fewer images a second.",
            );
            return;
        }
        let debug = !matches!(self.settings.mode, Mode::Direct | Mode::PathTrace);
        let most = self.settings.max_samples.max(1);
        if debug || !self.settings.accumulate {
            ui.label(egui::RichText::new(format!("{w} × {h}")).color(weak)).on_hover_text("The view's size in pixels (the window's times Render > resolution).");
        } else if st.samples >= most {
            ui.label(egui::RichText::new(format!("{} samples · {w} × {h}", st.samples)).color(weak))
                .on_hover_text("The image has all its samples (Render > max samples): the renderer rests until something changes.");
        } else {
            ui.label(egui::RichText::new(format!("{} / {most} samples · {w} × {h}", st.samples)).color(weak))
                .on_hover_text("The view stands still and gathers samples: edges smooth out, and a path-traced image loses its grain. It starts anew when the view or the scene changes.");
            ui.add(egui::ProgressBar::new(st.samples as f32 / most as f32).desired_width(72.0).desired_height(4.0).fill(style::QUANTITY));
        }
    }

    fn post_job(&mut self, ctx: &egui::Context) {
        // a steady recording's frame holds still until it is in the video:
        // its view goes out once (a walker in the water settling by a
        // micrometre each window frame restarted the frame's samples, and
        // it never had them all)
        if let Some(st) = &mut self.steady {
            if st.posted_for == Some(st.frames) {
                return;
            }
            st.posted_for = Some(st.frames);
        }
        // anything changing: the camera, the scene, a setting that changes
        // the traced image, bodies in motion? Then one sample per frame and
        // (optionally) fewer pixels. (A mouse button held in the view is not
        // a change: a click to select left the view coarse for a moment.)
        let pose = self.cam.pose();
        let trace = self.settings.trace_key();
        if pose != self.last_pose || self.doc.version != self.last_version || trace != self.last_trace || (!self.world.bodies.is_empty() && self.paused.is_none()) {
            self.last_change = Instant::now();
            self.last_pose = pose;
            self.last_version = self.doc.version;
            self.last_trace = trace;
        }
        let mut s = self.settings;
        // a steady recording's frame accumulates its samples and stops there
        // (on, it kept the GPU from the window)
        if let Some(st) = &self.steady {
            s.accumulate = true;
            s.max_samples = st.wants(s.max_samples);
            // (in about eight passes: each pass's post and hand-over cost as
            // much as a sample of a simple scene)
            // (and never in one, where the picture is filtered: that goes by
            // how far the passes are apart)
            let eighth = s.max_samples.div_ceil(8);
            s.spp = if s.denoise { eighth } else { s.spp.max(eighth) }.min(64);
        }
        if self.moving() {
            s.spp = 1;
        }
        // (an object shown alone is under the headlight too: in a room lit
        // by its lamps, which are objects and out of the picture with the
        // rest, it stood in the dark)
        if self.isolated.is_some() {
            s.headlight = s.headlight.max(self.headlight_was);
        }
        // a path-traced view that cannot gather samples, in motion or of a
        // scene that keeps changing by itself: direct light (a sample a
        // pixel of path tracing is speckle). Not for a picture asked for
        // over the control socket (that is of the view as it is set), nor
        // a frame rendered whole
        let restless = self.restless();
        if (self.active() || restless) && s.motion_direct && s.mode == Mode::PathTrace && self.shots.is_empty() {
            s.mode = Mode::Direct;
        }
        // and with `motion_bounces` at most (deep glass is most of a moving
        // frame's time): the same views, the same exceptions
        if (self.active() || restless) && self.shots.is_empty() {
            s.bounces = s.moving_bounces();
        }
        // the view starts to move: the fraction of the resolution it moves
        // at, from what the still view's passes took
        let live = self.active();
        if live
            && !self.was_live
            && let Some(budget) = self.motion_budget()
        {
            let was = self.motion.scale;
            self.motion.start(budget, self.settings.motion_scale);
            if let Some(p) = &self.pace
                && self.motion.scale != was
            {
                p.note(|| format!("moving resolution {was:.3} -> {:.3} as the view starts to move", self.motion.scale));
            }
        }
        // (a scene nothing is known of yet: its first frame's size, by the view's)
        self.motion.first_fits(self.render_size.0 * self.render_size.1, self.settings.motion_scale);
        let (w, h) = self.job_size();
        // moving water: the waves' clock while they are animated, and the ripples
        let now = self.now() as f32;
        let animate = self.waves_moving();
        let waves = if animate || !self.world.ripples.is_empty() {
            self.rain_at = self.now();
            Waves { time: now, wave_time: if animate { now * self.scene.wave_speed } else { 0.0 }, ripples: self.world.ripples.clone(), rain: Clock::at(self.rain_at) }
        } else if self.scene.env.rain > 0.0 {
            Waves { rain: Clock::at(self.rain_moment()), ..Waves::default() }
        } else {
            Waves::default()
        };
        let job = Job {
            scene: self.isolated.clone().unwrap_or_else(|| self.scene.clone()),
            scene_id: self.scene_id,
            cam: self.cam,
            s,
            w,
            h,
            waves,
            view: View {
                // (a steady recording's frames without the editor's outline,
                // and game mode's view: there is no editing there, and it
                // lay over what one walked up to. Nor where it is switched
                // off: View > Selection outline)
                selected: self.selected_in(self.seen()).filter(|_| self.outline_shows()),
                each: self.each_selected(self.seen()).filter(|_| self.outline_shows()),
                heat: self.heat,
                profile: self.profile,
                twinkle: self.twinkling().then(|| self.now() as f32),
            },
            serial: self.posted + 1,
            // (a still view's passes leave the desktop a share of the time;
            // a view the user moves takes all of it. One that moves only
            // because the scene does goes on for as long as the scene
            // moves: on the beat its frames have time over, and take all
            // of what they need, but drawn whole one after the other, with
            // no frame rate to hold, they kept the GPU busy all the time,
            // and leave the desktop its share as a still view does)
            load: self.steady.as_ref().map_or(if live && (!self.self_moving() || self.motion_budget().is_some()) { 1.0 } else { self.config.still_share.clamp(0.25, 1.0) }, |s| s.load),
            live,
            gather: (live && self.settings.motion_gather && self.steady.is_none() && self.shots.is_empty()).then_some(self.render_size),
            beat: self.motion_budget().map(|_| self.tick().as_secs_f32() * 1000.0 * if self.at_floor() { self.paced.k.max(1) as f32 } else { 1.0 }),
            whole: self.steady.is_some(),
        };
        if self.last_job.as_ref().is_none_or(|j| !j.same(&job)) {
            // whether its image starts anew (else it goes on from the last
            // job's samples: only what comes after the trace differs)
            let anew = self.last_job.as_ref().is_none_or(|j| !j.same_trace(&job));
            // a changing view's jobs go out at an even pace, the frame rate
            // asked for: each is drawn once, so views posted any faster
            // would only be dropped, and the motion shown would be uneven
            if job.live && anew {
                // (at the floor under a scene moving by itself: a frame
                // every so many beats)
                let floor = self.at_floor();
                let (now, tick) = (Instant::now(), self.tick() * if floor { self.paced.k.max(1) } else { 1 });
                // (at once while a screenshot waits: it is of the job posted
                // in the frame that asked for it, with what was asked before it)
                match motion::beat(self.last_post, now, tick, !self.shots.is_empty()) {
                    Some(beat) => self.last_post = beat,
                    None => {
                        ctx.request_repaint_after((self.last_post + tick).saturating_duration_since(now));
                        return;
                    }
                }
                self.motion_size = (w, h);
                self.paced_job = floor;
            }
            self.posted += 1;
            if let Some(p) = &mut self.pace {
                p.posted(self.posted);
                if job.live && !self.was_live {
                    p.began();
                }
            }
            self.was_live = job.live;
            self.render.post(job.clone(), anew);
            self.last_job = Some(job);
        }
        // (the job a screenshot rendering whole waits for: this one)
        if let Some(st) = &mut self.still
            && st.posted.is_none()
        {
            st.posted = Some(self.posted);
        }
    }

    fn test_hook(&mut self, ctx: &egui::Context) {
        let Some((path, n)) = self.test_shot.clone() else { return };
        self.test_drag_step();
        self.script_log(ctx);
        if self.frames.is_multiple_of(5) {
            eprintln!(
                "test: frame {} at {:.1} s, samples {}, gpu share {:.2} ({:.1} ms gpu, {:.1} ms cpu), traced {}, bodies {}, ripples {}",
                self.frames,
                self.perf.now.t,
                self.stats.samples,
                self.stats.gpu_share,
                self.stats.gpu_ms,
                self.stats.cpu_ms,
                self.stats.traced,
                self.world.bodies.len(),
                self.world.ripples.len()
            );
            if self.scene.env.rain > 0.0 {
                eprintln!("test: the rain as at {:.2} s", self.rain_at);
            }
            if let Some(g) = &self.game {
                eprintln!("test: game {} tall, feet {:.4?}, grounded {}, rocket {}, in water {:.2}", length_text(g.height), g.feet, g.grounded, g.jetting, g.wet);
            }
            #[cfg(feature = "profile")]
            eprintln!("test: heap {}", crate::prof::heap_since(&mut self.heap));
        }
        // (not while a screenshot of the window, P, is on its way: this one
        // closes the window, and under a busy GPU it came first)
        if self.window_shot.is_some() {
            ctx.request_repaint();
            return;
        }
        // asked again now and then: a headless compositor sometimes drops the request
        if self.frames >= n && (self.frames - n).is_multiple_of(20) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(egui::UserData::default()));
        }
        let shot = ctx.input(|i| {
            i.events.iter().find_map(|e| match e {
                egui::Event::Screenshot { image, user_data, .. } if user_data.data.is_none() => Some(image.clone()),
                _ => None,
            })
        });
        if let Some(img) = shot {
            let rgba: Vec<u8> = img.pixels.iter().flat_map(|c| c.to_array()).collect();
            let _ = crate::render::write_png(&path, img.size[0], img.size[1], &rgba);
            println!(
                "test shot: {} (render {:.1} ms, {}x{}, {} spp, ui {:.1} ms)",
                path.display(),
                self.stats.trace_ms + self.stats.post_ms,
                self.render_size.0,
                self.render_size.1,
                self.stats.samples,
                self.frame_ms
            );
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        ctx.request_repaint();
    }
}

impl App {
    /// Keys and buttons held from outside (`hold`), as input this frame:
    /// down as each starts, up as it runs out (as RAY_TEST_HOLD's are).
    fn inject_held(&mut self, raw: &mut egui::RawInput) {
        if self.held.is_empty() {
            return;
        }
        let now = self.cam_now();
        let pos = self.view_rect.center();
        let mut shift = false;
        for (name, until, down) in &mut self.held {
            let up = now >= *until;
            let event = |pressed: bool| match name.as_str() {
                "lmb" | "rmb" => {
                    let button = if name == "lmb" { egui::PointerButton::Primary } else { egui::PointerButton::Secondary };
                    Some(egui::Event::PointerButton { pos, button, pressed, modifiers: raw.modifiers })
                }
                "space" => Some(egui::Event::Key { key: egui::Key::Space, physical_key: None, pressed, repeat: false, modifiers: raw.modifiers }),
                k => egui::Key::from_name(&k.to_uppercase()).map(|key| egui::Event::Key { key, physical_key: None, pressed, repeat: false, modifiers: raw.modifiers }),
            };
            if name == "shift" {
                shift |= !up;
            } else if !*down && !up {
                raw.events.extend(event(true));
            } else if *down && up {
                raw.events.extend(event(false));
            }
            *down = true;
        }
        raw.modifiers.shift |= shift;
        self.held.retain(|(_, until, _)| now < *until);
    }

    /// Holds keys (w, a, s, d, r, f, q, e, space, shift...) and mouse buttons
    /// (lmb, rmb) for `seconds`, as if pressed: one already held is held
    /// longer (pressed once).
    pub(super) fn hold(&mut self, keys: &[String], seconds: f32) {
        let until = self.cam_now() + seconds.clamp(0.0, 600.0) as f64;
        for k in keys {
            let k = k.to_lowercase();
            match self.held.iter_mut().find(|h| h.0 == k) {
                Some(h) => h.1 = h.1.max(until),
                None => self.held.push((k, until, false)),
            }
        }
    }
}

impl eframe::App for App {
    /// Tab and Shift+Tab are game mode and the panels, so they are taken out
    /// of the input before egui sees them: egui moves the keyboard focus with
    /// them, and with nothing focused it focused the first field, after which
    /// the keys went to that field and Tab did nothing. Left to egui while a
    /// text field is being typed in (except in game mode, which has none).
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        // RAY_TEST_DROPFILE=frame:path: that file dropped on the window at
        // that frame, as the desktop hands it over (tests)
        if let Ok(v) = std::env::var("RAY_TEST_DROPFILE")
            && let Some((frame, path)) = v.split_once(':')
            && frame.trim().parse() == Ok(self.frames)
        {
            raw.dropped_files.push(egui::DroppedFile { path: Some(PathBuf::from(path)), ..Default::default() });
        }
        // RAY_TEST_TAB=n,m,...: Tab presses at those frames, through this same
        // path (tests)
        if std::env::var("RAY_TEST_TAB").is_ok_and(|v| v.split(',').any(|f| f.trim().parse() == Ok(self.frames))) {
            raw.events.push(egui::Event::Key { key: egui::Key::Tab, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE });
        }
        self.inject_held(raw);
        self.script_input(ctx, raw);
        // RAY_TEST_NUDGE (see test_hook): its key presses at frame 20
        if self.frames == 20
            && let Ok(v) = std::env::var("RAY_TEST_NUDGE")
        {
            let n: Vec<i32> = v.split(',').filter_map(|x| x.trim().parse().ok()).collect();
            let get = |i: usize| n.get(i).copied().unwrap_or(0);
            let modifiers = egui::Modifiers::COMMAND | if get(3) == 1 { egui::Modifiers::SHIFT } else { egui::Modifiers::NONE };
            raw.modifiers = modifiers;
            for (count, plus, minus) in [(get(0), egui::Key::ArrowRight, egui::Key::ArrowLeft), (get(1), egui::Key::ArrowUp, egui::Key::ArrowDown), (get(2), egui::Key::PageUp, egui::Key::PageDown)] {
                for _ in 0..count.abs() {
                    raw.events.push(egui::Event::Key { key: if count > 0 { plus } else { minus }, physical_key: None, pressed: true, repeat: false, modifiers });
                }
            }
        }
        // RAY_TEST_SLIDE (see test_slide): the pointer's own events, so that
        // what egui makes of a drag is what is tested
        if let Some((_, dx, again)) = &self.test_slide
            && let Some(rect) = ctx.data(|d| d.get_temp::<egui::Rect>(egui::Id::new("test slide")))
        {
            let at = |frame: u32| rect.center() + egui::vec2(dx * (frame.clamp(30, 50) - 30) as f32 / 20.0, 0.0);
            // (the second time: from the number again, half as far)
            let then = |frame: u32| rect.center() + egui::vec2(dx * (frame.clamp(64, 74) - 64) as f32 / 20.0, 0.0);
            let button = |pressed: bool, pos: egui::Pos2| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE };
            match self.frames {
                29 => raw.events.push(egui::Event::PointerMoved(at(29))),
                30 => raw.events.push(button(true, at(30))),
                31..=50 => raw.events.push(egui::Event::PointerMoved(at(self.frames))),
                60 => raw.events.push(button(false, at(60))),
                63 if *again => raw.events.push(egui::Event::PointerMoved(then(63))),
                64 if *again => raw.events.push(button(true, then(64))),
                65..=74 if *again => raw.events.push(egui::Event::PointerMoved(then(self.frames))),
                80 if *again => raw.events.push(button(false, then(80))),
                _ => {}
            }
        }
        // RAY_TEST_CARRY=1: the left button pressed a little off the middle
        // of the view (the selection's handles are in the middle) at frame
        // 31, the pointer moved to the right over frames 32 to 40, let go
        // at 45: what is there is picked up and carried (tests)
        if std::env::var_os("RAY_TEST_CARRY").is_some() {
            let at = |frame: u32| self.view_rect.center() + egui::vec2(40.0 + 6.0 * (frame.clamp(31, 40) - 31) as f32, 50.0);
            let button = |pressed: bool, pos: egui::Pos2| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE };
            match self.frames {
                30 => raw.events.push(egui::Event::PointerMoved(at(30))),
                31 => raw.events.push(button(true, at(31))),
                32..=40 => raw.events.push(egui::Event::PointerMoved(at(self.frames))),
                45 => raw.events.push(button(false, at(45))),
                _ => {}
            }
        }
        // RAY_TEST_WHEEL=notches: the pointer over the middle of the view at
        // frame 19, the wheel turned that many notches at frame 20 (tests)
        if let Ok(n) = std::env::var("RAY_TEST_WHEEL")
            && let Ok(notches) = n.trim().parse::<f32>()
        {
            if self.frames == 19 {
                raw.events.push(egui::Event::PointerMoved(self.view_rect.center()));
            } else if self.frames == 20 {
                raw.events.push(egui::Event::MouseWheel { unit: egui::MouseWheelUnit::Point, delta: egui::vec2(0.0, 50.0 * notches), modifiers: egui::Modifiers::NONE });
                self.test_wheel = Some(self.cam.exact());
            }
        }
        // RAY_TEST_HOLD=key:from-to,...: keys held over those frames (w, a,
        // s, d, r, f, space, shift; lmb, rmb: the mouse buttons), through
        // this same path (tests)
        if let Ok(spec) = std::env::var("RAY_TEST_HOLD") {
            for part in spec.split(',') {
                let Some((name, range)) = part.split_once(':') else { continue };
                let Some((a, b)) = range.split_once('-') else { continue };
                let (Ok(a), Ok(b)) = (a.parse::<u32>(), b.parse::<u32>()) else { continue };
                let key = match name {
                    "lmb" | "rmb" => {
                        let button = if name == "lmb" { egui::PointerButton::Primary } else { egui::PointerButton::Secondary };
                        for (at, pressed) in [(a, true), (b, false)] {
                            if at == self.frames {
                                let pos = egui::pos2(400.0, 300.0);
                                raw.events.push(egui::Event::PointerButton { pos, button, pressed, modifiers: raw.modifiers });
                            }
                        }
                        continue;
                    }
                    "space" => egui::Key::Space,
                    "shift" => {
                        raw.modifiers.shift = (a..b).contains(&self.frames);
                        continue;
                    }
                    k => match egui::Key::from_name(&k.to_uppercase()) {
                        Some(k) => k,
                        None => continue,
                    },
                };
                for (at, pressed) in [(a, true), (b, false)] {
                    if at == self.frames {
                        raw.events.push(egui::Event::Key { key, physical_key: None, pressed, repeat: false, modifiers: raw.modifiers });
                    }
                }
            }
        }
        if self.game.is_none() && ctx.wants_keyboard_input() {
            return;
        }
        raw.events.retain(|e| match e {
            egui::Event::Key { key: egui::Key::Tab, pressed, repeat, modifiers, .. } if !(modifiers.ctrl || modifiers.alt || modifiers.command) => {
                if *pressed && !*repeat {
                    self.tab = Some(modifiers.shift);
                }
                false
            }
            _ => true,
        });
    }

    /// The window closes: unsaved edits are kept (ui/recover.rs), so that
    /// closing it loses nothing; with none, nothing is left of this run's.
    /// A video is finished first.
    fn on_exit(&mut self) {
        if self.doc.dirty {
            // (how that failed was said before: stay_open)
            let _ = self.keep_edits(true);
        } else {
            self.desk.held.forget();
        }
        // (a video being finished, its sound put to it, is waited for: gone
        // with the window, it was left silent, with its parts beside it)
        // (for so long: a stalled ffmpeg does not hold the window)
        self.sound.close();
        self.stop_recording();
        let end = Instant::now() + VIDEO_FINISH;
        self.record_done.drain(..).for_each(|v| v.finish(end));
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // no more window frames than can be seen. The window does not wait
        // for the display (a hidden one would wait a second a frame, with
        // the control socket and a recording behind it), so without this,
        // every pointer event and repaint request would redraw it, hundreds
        // of times a second, on the GPU the image is traced on. (Tests: a
        // frame is a 60 Hz display's, as RAY_TEST_FRAMES and the frames of
        // RAY_TEST_HOLD count them.)
        let least = if self.test_shot.is_some() { TEST_FRAME } else { MIN_FRAME };
        if let Some(rest) = least.checked_sub(self.last.elapsed()) {
            std::thread::sleep(rest);
        }
        let now = Instant::now();
        let mut dt = (now - self.last).as_secs_f32().min(0.1);
        self.last = now;
        self.frame_ms = if self.frame_ms == 0.0 { dt * 1000.0 } else { self.frame_ms * 0.9 + dt * 100.0 };
        // (a test's frames stand while it waits: script.rs)
        self.frames += self.frame_counts() as u32;
        self.pointer_at_work = ctx.is_using_pointer() || self.test_draft;
        // (what the user has hold of: a press of the pointer, or the field
        // typed in. All it changes until it is let go is one undo step)
        let press = ctx.input(|i| if i.pointer.any_down() { i.pointer.press_start_time().map(f64::to_bits) } else { None });
        self.doc.frame(press.or_else(|| ctx.memory(|m| m.focused()).map(|id| id.value())), &self.sel);
        // (here, not in the browser's window: that is not drawn in game mode)
        if let Some(t) = &self.desk.thumbs {
            t.rest(self.file_dialog.is_none() || self.view_in_use());
        }
        if let Some(p) = &mut self.pace {
            p.dropped = self.render.dropped();
            p.frame(self.frames);
        }

        if self.last_check.elapsed().as_secs_f32() > 0.5 {
            self.last_check = Instant::now();
            self.look_at_file(true);
        }
        self.stay_open(ctx);

        if let Some(out) = self.render.take() {
            if let Some(p) = &mut self.pace {
                let gap = p.since_image();
                if gap > 60.0 || (out.live && std::env::var_os("RAY_PACE_ALL").is_some()) {
                    let st = &out.stats;
                    p.note(|| {
                        format!(
                            "image of job {} after {gap:.0} ms: {} x {}, live {}, pass {:.1} ms (trace {:.1}: GPU {:.0}% of rows in {:.1}, CPU {:.1}; post {:.1}), {} samples, {} posted",
                            out.serial, out.drawn[0], out.drawn[1], out.live, out.pass_ms, st.trace_ms, st.gpu_share * 100.0, st.gpu_ms, st.cpu_ms, st.post_ms, st.samples, self.posted
                        )
                    });
                }
                p.image(out.serial, out.drawn, out.live);
            }
            // (the menu bar's frames a second: of the moving view's images)
            if out.live && out.stats.traced {
                let dt = self.last_live.elapsed().as_secs_f32();
                self.last_live = Instant::now();
                self.view_fps = if dt > 0.3 || self.view_fps == 0.0 { (1.0 / dt.max(1e-3)).min(self.pace_fps()) } else { self.view_fps + (1.0 / dt.max(1e-3) - self.view_fps) * 0.1 };
            } else if !out.live {
                self.view_fps = 0.0;
            }
            self.shown = Some(out.image.clone());
            self.shown_serial = out.serial;
            self.gpu_state = out.gpu.clone();
            // the moving view's resolution follows what its frames take
            if out.stats.traced
                && !out.again
                && out.serial > self.motion_from
                && let Some(budget) = self.motion_budget()
            {
                let most = self.settings.motion_scale;
                let was = self.motion.scale;
                if !out.live {
                    // (a path-traced view moves in direct light: its still
                    // passes say nothing of a moving frame's time)
                    let fewer_bounces = self.settings.moving_bounces() < self.settings.bounces;
                    if (self.settings.motion_direct && self.settings.mode == Mode::PathTrace) || fewer_bounces {
                        self.motion.still_unlike(out.pass_ms / out.stats.spp.max(1) as f32);
                    } else {
                        self.motion.still(out.pass_ms / out.stats.spp.max(1) as f32);
                    }
                } else if out.live && out.drawn == [self.motion_size.0.max(8), self.motion_size.1.max(8)] && out.drawn == <[usize; 2]>::from(self.motion_size_of(self.render_size)) {
                    if self.paced_job {
                        // (a frame at the floor under a scene moving by
                        // itself: its beats follow its time, and the frame
                        // rate's fraction is left as it was, as it is
                        // while the view is still)
                        if self.paced.frame(out.pass_ms, budget, most) {
                            self.motion.go_on_at(motion::Paced::floor(most), most);
                        }
                    } else {
                        self.motion.frame(out.pass_ms, budget, most);
                        if self.self_moving() {
                            self.paced.watch(self.motion.scale, most, out.image.size[0] > out.drawn[0]);
                        } else {
                            self.paced.moved(self.motion.scale, most);
                        }
                    }
                } else if out.live && self.motion.first() && self.render_size.0 * self.render_size.1 > 0 {
                    // (the scene's first moving frame, at another size than
                    // a moving view's: whole, for a screenshot. It says what
                    // frames take all the same, by its pixels)
                    let pixels = (out.drawn[0] * out.drawn[1]) as f32 / (self.render_size.0 * self.render_size.1) as f32;
                    self.motion.first_frame(out.pass_ms, pixels, budget, most);
                }
                if let Some(p) = &self.pace
                    && self.motion.scale != was
                {
                    p.note(|| format!("moving resolution {was:.3} -> {:.3} after a pass of {:.1} ms at {} x {} (live {}), budget {budget:.1} ms", self.motion.scale, out.pass_ms, out.drawn[0], out.drawn[1], out.live));
                }
            }
            let size = out.image.size;
            let image = egui::ImageData::Color(out.image);
            match &mut self.texture {
                // (in place while the size stays: `set` makes a new texture
                // on the GPU every time)
                Some(t) if t.size() == size => t.set_partial([0, 0], image, egui::TextureOptions::LINEAR),
                Some(t) => t.set(image, egui::TextureOptions::LINEAR),
                None => {
                    eprintln!("ray: first frame shown {} ms after start", since_start());
                    self.texture = Some(ctx.load_texture("frame", image, egui::TextureOptions::LINEAR));
                }
            }
            self.stats = out.stats;
            self.prices = out.prices;
            if out.stats.traced && out.scene_id == self.scene_id {
                self.costs = out.costs;
            }
            if out.stats.traced && !out.again {
                self.perf.frame(out.stats.trace_ms + out.stats.post_ms);
            }
        }
        self.perf.tick();
        self.lap(0);

        // the preferences: the interface's size, and any change saved
        // (when the button is let go: changing the size under a slider being
        // dragged moved the slider, and the value jumped)
        if (ctx.zoom_factor() - self.config.ui_scale).abs() > 1e-3 && !ctx.input(|i| i.pointer.any_down()) {
            ctx.set_zoom_factor(self.config.ui_scale.clamp(0.5, 3.0));
        }
        // (saved once a drag ends: a slider rewrote the file every frame)
        if self.config != self.config_saved && !ctx.input(|i| i.pointer.any_down()) {
            self.config_saved = self.config.clone();
            // (said too: from a File menu checkbox, Preferences is not open)
            match self.config.save() {
                Ok(()) => self.config_error = None,
                Err(e) => {
                    self.say(format!("preferences not saved: {e}"));
                    self.config_error = Some(e);
                }
            }
        }
        let ppp = ctx.pixels_per_point();
        let screen = ctx.content_rect();
        self.window_px = [(screen.width() * ppp).round() as usize, (screen.height() * ppp).round() as usize];
        // the display the window is on, and its refresh rate (asked of the
        // desktop again when the window is on one not yet heard of)
        let monitor = ctx.input(|i| i.viewport().monitor_size).map(|m| [(m.x * ppp).round() as u32, (m.y * ppp).round() as u32]);
        self.display_hz = display::rate_for(monitor);
        if self.display_hz.is_none() {
            display::ask(monitor);
        }
        let rate = (self.pace_fps(), self.display_hz, monitor);
        if let Some(p) = &mut self.pace {
            p.rate = rate;
        }
        // a steady recording: the scene moves 1/fps once this frame is in
        // the video, and holds still meanwhile
        // (at the recording's own frame rate: one made over MCP says its own,
        // and at the preferences' its bodies fell faster or slower than its
        // waves)
        let fps = self.steady.as_ref().map_or(self.config.video_fps, |s| s.fps).clamp(5, 120);
        let filmed = self.record_frame(ctx, ppp);
        if let Some(step) = filmed {
            dt = if step { 1.0 / fps as f32 } else { 0.0 };
        }
        self.glide_step();
        self.window_shot(ctx);
        // Tab / Shift+Tab (raw_input_hook)
        if let Some(shift) = self.tab.take() {
            self.run_act(if shift { Act::Panels } else { Act::Game });
        }
        let playing = self.game.is_some();
        if playing {
            // no field keeps the keys while the interface is gone
            if let Some(id) = ctx.memory(|m| m.focused()) {
                ctx.memory_mut(|m| m.surrender_focus(id));
            }
        } else {
            self.interface(ctx);
        }
        self.show_toasts(ctx);
        self.lap(1);

        egui::CentralPanel::default().frame(egui::Frame::NONE.fill(egui::Color32::BLACK)).show(ctx, |ui| {
            let rect = ui.max_rect();
            self.view_rect = rect;
            let resp = ui.allocate_rect(rect, egui::Sense::click_and_drag());
            if let Some(tex) = &self.texture {
                let uv = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
                // (a steady recording's frames are of their own shape: whole,
                // not stretched to the view's)
                let size = tex.size_vec2();
                let at = if self.steady.is_some() { egui::Rect::from_center_size(rect.center(), size * (rect.width() / size.x).min(rect.height() / size.y)) } else { rect };
                ui.painter().image(tex.id(), at, uv, egui::Color32::WHITE);
            }
            if playing {
                self.game_frame(ctx, ui, dt);
            } else {
                self.view_input(ctx, &resp, dt);
                // (orbiting: the point the view turns about)
                if let Some(Gesture::Orbit(p)) = self.gesture
                    && let Some(at) = self.to_screen(Vec3::new(p[0] as f32, p[1] as f32, p[2] as f32))
                {
                    ui.painter().circle_stroke(at, 5.0, egui::Stroke::new(1.5, style::ACCENT));
                    ui.painter().circle_filled(at, 1.5, style::ACCENT);
                }
                self.draw_handles(ui);
                self.draw_axes(ui);
                self.error_banner(ui);
                self.charge_gauge(ui);
                if self.heat {
                    self.heat_legend(ui, rect);
                } else if self.settings.mode == Mode::Cost {
                    self.cost_legend(ui, rect);
                }
            }
            let ppp = ctx.pixels_per_point();
            let scale = self.settings.scale.clamp(0.05, 2.0);
            self.render_size = render_size(rect.width() * ppp * scale, rect.height() * ppp * scale);
            self.view_px = (rect.width() * ppp, rect.height() * ppp);
        });
        self.lap(2);
        // out of game mode: the view upright again (from a floor of the
        // walker's own) and the pointer free
        if self.game.is_none() {
            self.level_view();
        }
        if self.game.is_none() && self.game_grab {
            ctx.send_viewport_cmd(egui::ViewportCommand::CursorGrab(egui::CursorGrab::None));
            ctx.send_viewport_cmd(egui::ViewportCommand::CursorVisible(true));
            self.game_grab = false;
        }
        self.keys(ctx, dt);
        self.serve_remote();
        // a file dropped on the window is opened, as one picked in File >
        // Open recent is (a scene, or a screenshot with its scene in it);
        // one held over it is told so. Not in game mode, where the window
        // has the pointer. (Where the desktop hands the window such files:
        // under Wayland it may not)
        let (dropped, held): (Option<PathBuf>, bool) = ctx.input(|i| (i.raw.dropped_files.iter().find_map(|f| f.path.clone()), !i.raw.hovered_files.is_empty()));
        if self.game.is_none() {
            if let Some(path) = dropped {
                self.open_recent(path.clone());
                eprintln!("ray: {} dropped on the window: the scene is {}", path.display(), self.path.display());
            } else if held && !self.drop_told {
                self.say("let go, and the scene opens");
            }
        }
        self.drop_told = held;
        // (the scene held still: its emitters and bodies are not stepped)
        if self.paused.is_none() {
            self.emit_step(dt);
            self.physics_step(dt);
            self.ride_on();
        }
        self.sound_frame(ctx.input(|i| i.focused), dt, filmed == Some(true));
        self.lap(3);
        self.compile();
        self.lap(4);
        // someone at the controls (input within the last few seconds, keys
        // held from outside, a glide): the still view's passes give way to
        // a view that starts to move
        if ctx.input(|i| !i.events.is_empty() || i.pointer.is_moving() || i.pointer.any_down()) || !self.held.is_empty() || !self.glides.is_empty() {
            self.last_input = Instant::now();
        }
        // (RAY_TEST_ALERT=1 or 0: always, never: tests)
        let alert = match &self.test_alert {
            Some(on) => *on,
            None => self.last_input.elapsed() < ALERT,
        };
        self.render.alert(alert);
        // (whether NVIDIA's encoder works, asked once the viewer has been
        // up a moment with the view still: record::probe)
        if !self.probed && since_start() > 2000 && self.last_change.elapsed().as_secs_f32() > 1.0 && self.steady.is_none() {
            self.probed = true;
            record::probe();
        }
        self.post_job(ctx);
        let _ = self.keep_edits(false);
        self.lap(5);
        // (a screenshot of the window on its way: the GPU is the window's)
        let shooting = self.window_shot.is_some() || self.test_shot.as_ref().is_some_and(|(_, n)| self.frames >= *n);
        self.render.pause(shooting);
        self.finish_shots();
        self.finish_stills();
        self.finish_waits();
        // (a wait is answered within a twentieth of a second of its time)
        if !self.waits.is_empty() {
            ctx.request_repaint_after(std::time::Duration::from_millis(50));
        }
        self.test_hook(ctx);
        self.had_focus = ctx.memory(|m| m.focused().is_some());
        // RAY_TEST_GAME=1: into game mode once the view has a size (tests)
        if self.frames == 3 && std::env::var_os("RAY_TEST_GAME").is_some() {
            self.enter_game();
        }
        // RAY_TEST_RECORD=n,m: F10 at those frames, without the microphone
        // unless RAY_TEST_MIC=1 (tests)
        if std::env::var("RAY_TEST_RECORD").is_ok_and(|v| v.split(',').any(|f| f.trim().parse() == Ok(self.frames))) {
            self.test_mic = Some(std::env::var_os("RAY_TEST_MIC").is_some());
            self.run_act(Act::Record);
        }
        // RAY_TEST_TOUR=seconds: two views saved (the second from elsewhere),
        // the camera put somewhere else again, and View > Views > Fly
        // through them at frame 30, in that many seconds; where it is half
        // way and when the time is up (tests)
        if let Some(secs) = std::env::var("RAY_TEST_TOUR").ok().and_then(|v| v.parse::<f32>().ok()) {
            match self.frames {
                20 => {
                    self.save_view(0, None);
                    self.cam.translate(Vec3::new(2.0, 0.5, -1.0));
                    self.cam.look(0.6, -0.1);
                    self.save_view(1, None);
                }
                25 => {
                    self.cam.translate(Vec3::new(-3.0, 1.0, 2.0));
                    self.cam.look(-1.0, 0.2);
                }
                30 => {
                    self.fly_through_views();
                    if let Some(g) = self.glides.back_mut() {
                        g.secs = secs;
                    }
                }
                f if f == 30 + (secs * 30.0) as u32 || f == 30 + (secs * 60.0) as u32 + 20 => {
                    let e = self.cam.exact();
                    let off: Vec<String> = self.scene.views.iter().map(|v| format!("{:.4}", ((e[0] - v.position[0]).powi(2) + (e[1] - v.position[1]).powi(2) + (e[2] - v.position[2]).powi(2)).sqrt())).collect();
                    let yaw = self.scene.views.last().map_or(0.0, |v| ((v.yaw - self.cam.yaw + std::f32::consts::PI).rem_euclid(std::f32::consts::TAU) - std::f32::consts::PI).to_degrees().abs());
                    eprintln!("test: tour: at frame {f} the camera is {} m from the views, {yaw:.2} degrees from the last one's way, gliding {}", off.join(" and "), !self.glides.is_empty());
                }
                _ => {}
            }
        }
        // RAY_TEST_LOOK_FROM=+x (-x, +y, -y, +z, -z): at frame 20, as a
        // click on that end of the axes in the view's corner; a second
        // later, where the camera is from the point it went round (tests)
        if let Ok(v) = std::env::var("RAY_TEST_LOOK_FROM")
            && let Some(axis) = ["x", "y", "z"].iter().position(|a| v.trim().ends_with(a))
        {
            if self.frames == 20 {
                self.look_from(axis, !v.trim().starts_with('-'));
                self.test_orbit = self.glides.front().and_then(|g| g.orbit).map(|o| o.0);
            } else if self.frames == 80
                && let Some(p) = self.test_orbit
            {
                let e = self.cam.exact();
                let d: [f64; 3] = std::array::from_fn(|i| e[i] - p[i]);
                let far = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt().max(1e-9);
                eprintln!("test: look from {}: the camera is {:.3} m from the point, toward ({:.3}, {:.3}, {:.3}); yaw {:.1}, pitch {:.1} degrees; gliding {}", v.trim(), far, d[0] / far, d[1] / far, d[2] / far, self.cam.yaw.to_degrees(), self.cam.pitch.to_degrees(), !self.glides.is_empty());
            }
        }
        // (and the frame at which the flames showing as drafts become
        // more or fewer: how long a flame let go, or a scene opened, takes
        // to be there in full)
        if let Some(was) = self.test_drafts
            && was != self.scene.drafts
        {
            eprintln!("test: flame drafts {was} -> {} at frame {}, {} ms after start", self.scene.drafts, self.frames, since_start());
            self.test_drafts = Some(self.scene.drafts);
        }
        // RAY_TEST_SLIDE: the dragged field's value, the flames showing as
        // drafts and the pointer, before the drag, while the button is
        // still down after it, and after it is let go (twice)
        if let Some((key, _, _)) = &self.test_slide
            && [28, 55, 75, 100, 190].contains(&self.frames)
            && let Selection::Node { top, sub } = &self.sel
        {
            let value = self.doc.node(*top, sub).and_then(|n| n.get(key.as_str())).cloned().unwrap_or_default();
            eprintln!("test: slide frame {}: {key} = {value}, flame drafts {}, the pointer at work {}", self.frames, self.scene.drafts, self.pointer_at_work);
        }
        // RAY_TEST_NUDGE=right,away,up[,keys]: at frame 20 those key presses
        // (Ctrl + arrows right / up, Page Up; negative: the other way; keys:
        // 1 with Shift), through the input; the selected object's position
        // at frame 24 (tests)
        if let Ok(v) = std::env::var("RAY_TEST_NUDGE") {
            let n: Vec<i32> = v.split(',').filter_map(|x| x.trim().parse().ok()).collect();
            if self.frames == 24
                && let Some((top, _)) = self.sel.last()
            {
                eprintln!("test: nudge: the object is at {:?}, unsaved edits {}", self.position_of(&(top, vec![])).to_array(), self.doc.dirty);
            }
            let _ = n;
        }
        // RAY_TEST_FRAME=1: Frame (Period) at frame 20, on the selection or
        // with none on everything; how far the camera then is from the
        // origin and which way it looks (tests)
        if self.frames == 20 && std::env::var_os("RAY_TEST_FRAME").is_some() {
            self.run_act(Act::Frame);
            let e = self.cam.exact();
            eprintln!("test: frame: the camera is at ({:.3}, {:.3}, {:.3}), {:.3} m from the origin", e[0], e[1], e[2], (e[0] * e[0] + e[1] * e[1] + e[2] * e[2]).sqrt());
        }
        // RAY_TEST_AROUND=1: View > Go once around at frame 20; a second
        // later, how far the camera is from the point it goes round and how
        // far round it is (tests)
        if std::env::var_os("RAY_TEST_AROUND").is_some() {
            if self.frames == 20 {
                self.go_around();
                self.test_orbit = self.glides.front().and_then(|g| g.orbit).map(|o| o.0);
                self.test_wheel = Some(self.cam.exact());
            } else if self.frames == 80
                && let (Some(p), Some(from)) = (self.test_orbit, self.test_wheel)
            {
                let e = self.cam.exact();
                let off = |a: [f64; 3]| ((a[0] - p[0]).powi(2) + (a[1] - p[1]).powi(2) + (a[2] - p[2]).powi(2)).sqrt();
                let round = ((e[0] - p[0]).atan2(e[2] - p[2]) - (from[0] - p[0]).atan2(from[2] - p[2])).to_degrees().rem_euclid(360.0);
                eprintln!("test: around: {:.4} m from the point (it was {:.4}), {round:.1} degrees round, gliding {}", off(e), off(from), !self.glides.is_empty());
            }
        }
        // RAY_TEST_FOCUS=x,y: at frame 20 the lens is focused on what is at
        // that place in the view (shares of its width and height), as
        // Render > Camera > focus on and a click there (tests)
        if self.frames == 20
            && let Ok(v) = std::env::var("RAY_TEST_FOCUS")
            && let Some((x, y)) = v.split_once(',').and_then(|(x, y)| Some((x.trim().parse::<f32>().ok()?, y.trim().parse::<f32>().ok()?)))
        {
            let r = self.view_rect;
            let at = egui::pos2(r.left() + r.width() * x, r.top() + r.height() * y);
            let (c, d) = self.view_ray(at);
            let along = pick_ray(self.seen(), &c, &self.settings, c.pos, d).map_or(0.0, |p| p.t);
            let middle = pick_ray(self.seen(), &c, &self.settings, c.pos, c.f).map_or(0.0, |p| p.t);
            self.pick_focus = true;
            let focus = self.focus_at(at);
            eprintln!("test: focus: {:.4} m (the point is {along:.4} m off along its ray; the middle of the view is {middle:.4} m off), the setting {:.4}, picking {}", focus.unwrap_or(0.0), self.settings.focus, self.pick_focus);
        }
        // RAY_TEST_RECOVER=1: what was kept of this scene's unsaved edits
        // (if anything) is said at frame 8 and recovered at frame 10 (tests)
        // (=discard: and what was kept discarded at frame 14, the recovered
        // edits staying in the document)
        if let Ok(how) = std::env::var("RAY_TEST_RECOVER") {
            match self.frames {
                8 => eprintln!("test: recover: {} objects, {}", self.doc.objects().len(), if self.recovery.is_some() { "edits were kept" } else { "nothing was kept" }),
                10 => {
                    let r = self.recover_edits();
                    eprintln!("test: recover: {}: {} objects, unsaved edits {}, the file edited is {}", r.map_or_else(|e| e, |_| "recovered".to_string()), self.doc.objects().len(), self.doc.dirty, self.path.display());
                }
                14 if how == "discard" => self.discard_kept(),
                _ => {}
            }
        }
        // RAY_TEST_OPEN_AT=frame:path: that scene opened at that frame, over
        // whatever is in hand, as File > Open does; and a second later, how
        // many of its flames still show as drafts (tests)
        if let Ok(v) = std::env::var("RAY_TEST_OPEN_AT")
            && let Some((frame, path)) = v.split_once(':')
            && let Ok(frame) = frame.trim().parse::<u32>()
        {
            if frame == self.frames {
                let r = self.open(PathBuf::from(path));
                eprintln!("test: open: {} (flame drafts {})", r.map_or_else(|e| e, |_| format!("opened {}", self.path.display())), self.scene.drafts);
            } else if frame + 60 == self.frames {
                eprintln!("test: open: a second later, flame drafts {}", self.scene.drafts);
            }
        }
        // RAY_TEST_VIEWS=1: the view saved at frame 20 (Ctrl+Shift+1), the
        // camera moved and turned at 25, back to the view at 30 (Ctrl+1);
        // how far it is from it part way and in the end (tests)
        if std::env::var_os("RAY_TEST_VIEWS").is_some() {
            match self.frames {
                20 => {
                    self.save_view(0, None);
                    self.test_wheel = Some(self.cam.exact());
                }
                25 => {
                    self.cam.translate(Vec3::new(3.0, 1.0, -2.0));
                    self.cam.look(0.8, 0.2);
                }
                30 => {
                    self.go_to_view(0);
                }
                40 | 100 => {
                    let (e, from) = (self.cam.exact(), self.test_wheel.unwrap_or_default());
                    let off = ((e[0] - from[0]).powi(2) + (e[1] - from[1]).powi(2) + (e[2] - from[2]).powi(2)).sqrt();
                    let yaw = self.scene.views.first().map_or(0.0, |v| (v.yaw - self.cam.yaw).abs());
                    eprintln!("test: views: at frame {} the camera is {off:.4} m and {:.2} degrees from view 1 of {}", self.frames, yaw.to_degrees(), self.scene.views.len());
                }
                _ => {}
            }
        }
        // (RAY_TEST_WHEEL: how far the camera has come, a frame after the
        // wheel turned and a second after)
        if let Some(from) = self.test_wheel
            && matches!(self.frames, 21 | 80)
            && std::env::var_os("RAY_TEST_WHEEL").is_some()
        {
            let e = self.cam.exact();
            let moved = ((e[0] - from[0]).powi(2) + (e[1] - from[1]).powi(2) + (e[2] - from[2]).powi(2)).sqrt();
            eprintln!("test: wheel: at frame {} the camera has moved {moved:.4} m", self.frames);
        }
        // RAY_TEST_ORBIT=degrees: from frame 20 the view turns about the
        // point in its middle, by that much over twenty frames, as an Alt +
        // drag begun there (tests: the point stays in the middle)
        if let Ok(v) = std::env::var("RAY_TEST_ORBIT")
            && let Ok(degrees) = v.trim().parse::<f32>()
        {
            let middle = self.view_rect.center();
            match self.frames {
                20 => self.test_orbit = Some(self.orbit_pivot(middle)),
                21..=40 => {
                    if let Some(p) = self.test_orbit {
                        self.cam.orbit(p, degrees.to_radians() / 20.0, 0.1 / 20.0);
                    }
                }
                41 => {
                    if let Some(p) = self.test_orbit.take() {
                        let at = self.to_screen(Vec3::new(p[0] as f32, p[1] as f32, p[2] as f32)).unwrap_or(egui::Pos2::ZERO);
                        let e = self.cam.exact();
                        let off = ((e[0] - p[0]).powi(2) + (e[1] - p[1]).powi(2) + (e[2] - p[2]).powi(2)).sqrt();
                        eprintln!("test: orbit: the pivot is {:.2} points from the view's middle, {off:.3} m from the camera, which looks {:.1} degrees round", (at - middle).length(), self.cam.yaw.to_degrees());
                    }
                }
                _ => {}
            }
        }
        // RAY_TEST_PASTE=json at frame 20: that text pasted, as Ctrl+V with
        // it on the clipboard; =selection: the selected object's JSON, as
        // Ctrl+C then Ctrl+V (tests: the clipboard itself is the desktop's)
        if self.frames == 20
            && let Ok(text) = std::env::var("RAY_TEST_PASTE")
        {
            let text = match (&self.sel, text.as_str()) {
                (Selection::Node { top, sub }, "selection") => self.doc.node(*top, sub).and_then(|n| serde_json::to_string_pretty(n).ok()).unwrap_or_default(),
                (Selection::Several(_), "selection") => self.several_text(),
                _ => text,
            };
            self.paste(&text);
            let said = self.message.as_ref().map_or("", |m| m.0.as_str());
            eprintln!("test: paste: {said}; {} objects, selected {:?}", self.doc.objects().len(), self.sel);
        }
        // RAY_TEST_ISOLATE=n: View > Isolate selection at frame n (tests)
        if std::env::var("RAY_TEST_ISOLATE").is_ok_and(|v| v.trim().parse() == Ok(self.frames)) {
            self.run_act(Act::Isolate);
        }
        // RAY_TEST_PAUSE=n: Z (the scene held still) at frame n (tests)
        if std::env::var("RAY_TEST_PAUSE").is_ok_and(|v| v.trim().parse() == Ok(self.frames)) {
            self.run_act(Act::Pause);
        }
        // RAY_TEST_SAVE=n: the scene saved at frame n, as Ctrl+S (tests)
        if std::env::var("RAY_TEST_SAVE").is_ok_and(|v| v.trim().parse() == Ok(self.frames)) {
            self.run_act(Act::Save);
        }
        // RAY_TEST_SCREENSHOT=n: P at frame n (tests)
        if std::env::var("RAY_TEST_SCREENSHOT").is_ok_and(|v| v.trim().parse() == Ok(self.frames)) {
            self.run_act(Act::Screenshot);
        }
        // recording: a frame of the window at the video's rate (a steady
        // recording is of the view, and moves on with the images)
        if self.recorder.is_some() {
            if self.steady.is_some() {
                // (nothing to keep time by: the render's images wake the
                // window, and a frame just taken asks for the next below)
            } else {
                let every = std::time::Duration::from_secs_f32(1.0 / self.config.video_fps.clamp(5, 120) as f32);
                let since = self.last_capture.elapsed();
                if since + std::time::Duration::from_micros(500) >= every {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(egui::UserData::new(record::Tag)));
                    // (on the beat unless far behind)
                    self.last_capture = if since < every * 2 { self.last_capture + every } else { Instant::now() };
                }
                ctx.request_repaint_after(every.saturating_sub(self.last_capture.elapsed()));
            }
        }

        // keep drawing while something moves, at the pace of the frame rate
        // asked for; an accumulating image wakes the window itself (the
        // render thread asks for a frame with each image), so it is not
        // redrawn for nothing meanwhile
        let water_moves = self.water_moving();
        if self.steady.is_some() {
            // a frame rendered whole (a steady recording, a screenshot): the
            // scene holds still until it is done, so there is nothing to
            // redraw for but its images, which wake the window themselves.
            // Redrawn at the frame rate, the window took the GPU from the
            // render: a video's frames 13-21% longer
            ctx.request_repaint_after(std::time::Duration::from_millis(250));
        } else if self.gesture.is_some() || self.game.is_some() || !self.glides.is_empty() || !self.held.is_empty() || !self.world.bodies.is_empty() || water_moves || self.dolly != [0.0; 3] || (self.config.smooth_scene_motion && self.restless()) {
            // (an emitter's copies in flight among them: they move with the
            // window's frames)
            ctx.request_repaint_after(self.tick().saturating_sub(self.last.elapsed()));
        } else if self.active() {
            // (the view stood still a moment ago: a frame as that moment
            // ends, to send the still view's job; nothing else would wake
            // the window, the renderer waiting for it)
            ctx.request_repaint_after(std::time::Duration::from_millis(150).saturating_sub(self.last_change.elapsed()) + std::time::Duration::from_millis(1));
        } else if self.twinkling() {
            ctx.request_repaint_after(std::time::Duration::from_millis(33));
        } else if self.emitting() {
            // (emissions keep pace with the frames: they must keep coming)
            ctx.request_repaint_after(std::time::Duration::from_millis(50));
        } else {
            ctx.request_repaint_after(std::time::Duration::from_millis(250));
        }
        // (flames being drawn in full while their drafts show: looked for
        // soon again, whatever else there is to wait for. The thread wakes
        // the window when it is through, but not one begun before there
        // was a window)
        if self.full_flames.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(33));
        }
    }

}

impl App {
    /// While recording: this frame's screenshot of the window (asked for last
    /// frame) to the recorder, with the pointer where it shows; the time in
    /// the title (outside the window, so not in the video). And a finished
    /// recording's file, once it is written. A steady recording's frame:
    /// whether the scene moves on now (None: not steady).
    fn record_frame(&mut self, ctx: &egui::Context, ppp: f32) -> Option<bool> {
        // the encoder gave up by itself: say why now, not when F10 is pressed
        if self.recorder.as_ref().is_some_and(record::Recorder::failed)
            && let Some(r) = self.recorder.take()
        {
            // (no video for its sound)
            if let Some(wav) = self.sound.end_track() {
                let _ = std::fs::remove_file(wav);
            }
            self.record_done.extend(r.stop());
            self.end_steady();
        }
        let mut step = None;
        // a screenshot rendering whole: the scene holds still meanwhile
        if self.recorder.is_none() && self.still_frame() {
            step = Some(false);
        }
        if let Some(r) = &self.recorder {
            let shot = ctx.input(|i| {
                i.events.iter().find_map(|e| match e {
                    egui::Event::Screenshot { image, user_data, .. } if user_data.data.as_ref().is_some_and(|d| d.downcast_ref::<record::Tag>().is_some()) => Some(image.clone()),
                    _ => None,
                })
            });
            // (hidden while looking around, panning and in game mode)
            let hidden = self.game.is_some() || matches!(self.gesture, Some(Gesture::Look | Gesture::Orbit(_) | Gesture::Pan(_)));
            let at = if hidden { None } else { ctx.input(|i| i.pointer.hover_pos()) };
            match &mut self.steady {
                None => {
                    if let Some(image) = shot {
                        r.frame(image, at, ppp);
                    }
                }
                // the view, once the image shown is of the last job, whole
                Some(s) => {
                    let drawn = self.shown_serial == self.posted && (self.stats.samples >= s.wants(self.settings.max_samples) || !self.stats.traced);
                    let image = self.shown.clone().filter(|_| drawn);
                    let stepped = s.tick(image.is_some());
                    if let Some(image) = image {
                        r.frame(image, None, 1.0);
                        // (the next frame's view goes out in this frame of
                        // the window; where nothing changed, the image shown
                        // is the next frame's too, taken at once)
                        ctx.request_repaint();
                    }
                    step = Some(stepped);
                }
            }
        }
        // a steady recording of so many frames: ended once it has them
        if self.steady.as_ref().is_some_and(record::Steady::done) {
            self.stop_recording();
        }
        // the title: the scene (● with unsaved edits), or while recording the
        // time and where it goes (outside the window: not in the video)
        let title = match &self.recorder {
            Some(r) => {
                let mic = if r.mic { " + microphone" } else { "" };
                let (time, steady) = match &self.steady {
                    Some(s) => (s.frames as f32 / s.fps as f32, format!(" steady, {} frames", s.frames)),
                    None => (r.started.elapsed().as_secs() as f32, String::new()),
                };
                format!("● REC {}{steady}  → {}{mic}  (F10 stops) — ray", record::clock(time), r.path.display())
            }
            None => {
                let name = self.path.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default();
                format!("{name}{} — ray", if self.doc.dirty { " ●" } else { "" })
            }
        };
        if title != self.title {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title.clone()));
            self.title = title;
        }
        if let Some(i) = self.record_done.iter().position(record::Finishing::is_finished) {
            match self.record_done.remove(i).join() {
                Ok(path) => {
                    let path = std::fs::canonicalize(&path).unwrap_or_else(|_| PathBuf::from(path));
                    self.desk.toasts.video(path.clone());
                    self.last_video = Some((path, Instant::now()));
                }
                Err(e) => {
                    self.say(format!("recording failed: {e}"));
                    self.record_error = Some(e);
                }
            }
        }
        step
    }

    /// Starts a recording: of the window as drawn, or (`steady`) of the view,
    /// a whole frame at a time at the steady recording's size. Its file.
    /// (The title says it records, and where: a note in the window would be
    /// in the video.)
    fn start_recording(&mut self, steady: Option<record::Steady>, quality: u32) -> Result<PathBuf, String> {
        if self.still.take().is_some() {
            self.end_steady();
            self.last_still = Some(Err("a recording started".into()));
        }
        let r = record::Recorder::start(
            &config::expand(&self.config.videos),
            steady.as_ref().map_or(self.window_px, |s| s.size),
            self.test_mic.unwrap_or(self.config.microphone),
            steady.as_ref().map_or(self.config.video_fps, |s| s.fps),
            quality,
            steady.is_some(),
        )?;
        let path = r.path.clone();
        self.recorder = Some(r);
        match steady {
            Some(st) => {
                if self.config.video_sound {
                    self.sound.start_track(&path, st.fps);
                }
                self.set_steady(st);
            }
            None => self.end_steady(),
        }
        self.record_error = None;
        Ok(path)
    }

    /// Ends the recording (its file is finished in the background).
    fn stop_recording(&mut self) {
        if let Some(r) = self.recorder.take() {
            self.say(format!("finishing {}…", r.path.display()));
            if let Some(wav) = self.sound.end_track() {
                r.sound(wav);
            }
            self.record_done.extend(r.stop());
            self.end_steady();
        }
    }

    /// A steady recording over: the scene's clock goes on from where it left
    /// it.
    fn end_steady(&mut self) {
        if let Some(s) = self.steady.take() {
            let wall = self.clock.elapsed().as_secs_f64();
            self.clock_behind = wall - s.t;
            self.cam_clock.steady_ends(wall, s.t);
        }
    }

    /// The menu, the panels and the windows (all of it but the view; none
    /// of it in game mode).
    fn interface(&mut self, ctx: &egui::Context) {
        let bar = |ctx: &egui::Context| egui::Frame::side_top_panel(&ctx.style());
        egui::TopBottomPanel::top("menu").frame(bar(ctx).inner_margin(egui::Margin::symmetric(8, 4))).show(ctx, |ui| self.menu(ui));
        if self.show_perf {
            if self.config.load_charts {
                egui::TopBottomPanel::bottom("perf").resizable(true).default_height(150.0).min_height(90.0).show(ctx, |ui| {
                    self.config.load_charts = !self.perf.ui(ui);
                });
            } else {
                egui::TopBottomPanel::bottom("perf strip").exact_height(26.0).frame(bar(ctx).inner_margin(egui::Margin::symmetric(8, 0))).show(ctx, |ui| {
                    self.config.load_charts = self.perf.strip(ui);
                });
            }
        }
        if self.show_scene {
            egui::SidePanel::left("scene").resizable(true).default_width(360.0).min_width(334.0).show(ctx, |ui| {
                egui::ScrollArea::vertical().show(ui, |ui| style::held(ui, |ui| self.scene_panel(ui)));
            });
        }
        if self.show_render {
            egui::SidePanel::right("render").resizable(true).default_width(332.0).min_width(324.0).show(ctx, |ui| {
                egui::ScrollArea::vertical().show(ui, |ui| style::held(ui, |ui| self.render_panel(ui)));
            });
        }
        if self.help {
            self.help_window(ctx);
        }
        self.file_window(ctx);
        self.palette_window(ctx);
        self.previews.poll(ctx);
        self.preferences_window(ctx);
        self.library_window(ctx);
        self.modifier_window(ctx);
        self.repeat_window(ctx);
        if self.show_env {
            let mut open = true;
            // beside the render panel (the view's edge; before the first frame
            // has measured it, the screen's less that panel's width)
            let screen = ctx.content_rect();
            let right = if self.view_rect.width() > 1.0 { self.view_rect.right() } else { screen.right() - 332.0 };
            let at = egui::pos2(right - 8.0, screen.top() + 40.0);
            egui::Window::new("Environment")
                .open(&mut open)
                .pivot(egui::Align2::RIGHT_TOP)
                .default_pos(at)
                .default_width(350.0)
                // (as tall as its rows where the window has the room: at
                // 560 points its colours were below the fold)
                .default_height((ctx.content_rect().height() - at.y - 190.0).clamp(560.0, 900.0))
                .show(ctx, |ui| egui::ScrollArea::vertical().show(ui, |ui| style::held(ui, |ui| self.env_inspector(ui))));
            self.show_env = open;
        }
    }
}

/// A walker's frame (f64 rows) as the camera's.
fn frame_mat(m: [[f64; 3]; 3]) -> Mat3 {
    Mat3 { m: m.map(|r| Vec3::new(r[0] as f32, r[1] as f32, r[2] as f32)) }
}

#[cfg(test)]
mod tests {
    /// Screenshots within one second do not overwrite each other.
    #[test]
    fn screenshots_are_named_apart() {
        let dir = std::env::temp_dir().join(format!("ray-test-{}-shots", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let first = super::shot_path(&dir, "bonsai", "2026-10-29-1200-00");
        assert_eq!(first, dir.join("bonsai-2026-10-29-1200-00.png"));
        std::fs::write(&first, b"x").unwrap();
        let second = super::shot_path(&dir, "bonsai", "2026-10-29-1200-00");
        assert_eq!(second, dir.join("bonsai-2026-10-29-1200-00-2.png"));
        std::fs::write(&second, b"x").unwrap();
        assert_eq!(super::shot_path(&dir, "bonsai", "2026-10-29-1200-00"), dir.join("bonsai-2026-10-29-1200-00-3.png"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A screenshot carries its moment: the scene (the biggest saved one
    /// here, a megabyte of JSON) comes back exactly, ahead of the pixels;
    /// the Open window lists it; its scene file is the one it was taken of;
    /// a picture with no scene in it does not open.
    #[test]
    fn screenshots_carry_the_scene() {
        let dir = std::env::temp_dir().join(format!("ray-test-{}-stills", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let scene: serde_json::Value = serde_json::from_str(&std::fs::read_to_string("saves/bonsai.json").unwrap()).unwrap();
        let moment = serde_json::json!({"source": "/somewhere/bonsai.json", "objects": 7, "game": {"feet": [1.0, 2.0, 3.0], "height": 0.0042}});
        let (s, m) = (scene.to_string(), moment.to_string());
        let png = dir.join("bonsai-shot.png");
        let rgba: Vec<u8> = (0..4 * 6 * 4).map(|i| i as u8).collect();
        crate::render::write_png_text(&png, 6, 4, &rgba, &[(crate::scene::STILL_SCENE, &s, true), (crate::scene::STILL_MOMENT, &m, true), ("Description", "ray: a test", false)]).unwrap();
        assert!(std::fs::metadata(&png).unwrap().len() < s.len() as u64 / 3, "the scene is compressed");
        let (v, back) = crate::scene::read_doc(&png).unwrap();
        assert_eq!((v, back.clone()), (scene, Some(moment)));
        assert_eq!(super::still_source(&png, back.as_ref().unwrap()), std::path::PathBuf::from("/somewhere/bonsai.json"));
        assert_eq!(super::still_entry(&png), Some((7, "screenshot of bonsai.json, the walker 4.20 mm tall".to_string())));
        // (the pixels as they were)
        let mut r = png::Decoder::new(std::io::BufReader::new(std::fs::File::open(&png).unwrap())).read_info().unwrap();
        let mut px = vec![0; r.output_buffer_size().unwrap()];
        r.next_frame(&mut px).unwrap();
        assert_eq!(px, rgba);
        let plain = dir.join("plain.png");
        crate::render::write_png(&plain, 6, 4, &rgba).unwrap();
        assert!(crate::scene::read_doc(&plain).unwrap_err().contains("no scene"));
        assert_eq!(super::still_entry(&plain), None);
        assert!(crate::scene::read_doc(std::path::Path::new("saves/bonsai.json")).unwrap().1.is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The Open window's descriptions: the first sentence, cut short with
    /// an ellipsis when long.
    #[test]
    fn first_sentences() {
        assert_eq!(super::first_sentence("A box. With a lid.", 110), "A box.");
        assert_eq!(super::first_sentence("No full stop here", 110), "No full stop here");
        let cut = super::first_sentence(&"word ".repeat(40), 20);
        assert!(cut.ends_with('…') && cut.chars().count() <= 21, "{cut}");
    }

    /// The camera's clock runs with the wall's, with a recording's while
    /// frames are rendered whole, and reads the same either side of where
    /// one begins and ends, however long the scene was held before (it does
    /// not look at that).
    #[test]
    fn the_cameras_clock_has_no_seams() {
        let mut c = super::CamClock::default();
        assert_eq!(c.now(10.0, None), 10.0);
        // a recording begins at 10 on the wall, 3.5 on its own clock (the
        // scene's, held since long ago)
        c.steady_starts(c.now(10.0, None), 3.5);
        assert_eq!(c.now(10.0, Some(3.5)), 10.0, "the same as it begins");
        // twenty seconds of rendering for half a second of video
        assert_eq!(c.now(30.0, Some(4.0)), 10.5, "it moves with the video");
        c.steady_ends(30.0, 4.0);
        assert_eq!(c.now(30.0, None), 10.5, "the same as it ends");
        assert_eq!(c.now(31.0, None), 11.5, "and with the wall clock again");
        // another, begun while the first's offset is in hand
        c.steady_starts(c.now(40.0, None), 4.0);
        assert_eq!(c.now(40.0, Some(4.0)), 20.5);
        assert_eq!(c.now(45.0, Some(4.25)), 20.75);
    }

    /// A glide round a point: the camera stays as far from it, at its
    /// height, looking at it as it did; a quarter of the way through a
    /// whole turn it is a quarter round; at the end it is where it began
    /// (and says so, for a glide queued after it). A plain glide goes
    /// straight from pose to pose.
    #[test]
    fn a_glide_goes_round_a_point() {
        use super::{App, Glide};
        let (pivot, start) = ([1.0, 2.0, -3.0], [1.0, 3.5, 5.0]);
        // (looking at the point: along -z from 8 m off, down a little)
        let pitch = (-1.5f32 / 8.139_41).asin();
        let g = App::orbit_glide(pivot, std::f32::consts::TAU, start, [0.0, pitch, 50.0], pitch, 50.0, 0.0, 8.0, true);
        let off = |p: [f64; 3]| ((p[0] - pivot[0]).powi(2) + (p[2] - pivot[2]).powi(2)).sqrt();
        for k in 0..=8 {
            let e = k as f32 / 8.0;
            let (place, yaw, at_pitch, _) = g.at(e);
            let p = place.unwrap();
            assert!((off(p) - 8.0).abs() < 1e-4 && (p[1] - 3.5).abs() < 1e-4, "{e}: {p:?}");
            assert!((at_pitch - pitch).abs() < 1e-6);
            // (still looking at the point: the yaw is the way to it)
            let to = ((pivot[0] - p[0]) as f32, (pivot[2] - p[2]) as f32);
            let want = (-to.0).atan2(-to.1);
            let turned = (yaw - want + std::f32::consts::PI).rem_euclid(std::f32::consts::TAU) - std::f32::consts::PI;
            assert!(turned.abs() < 1e-4, "{e}: yaw {yaw}, the point is toward {want}");
        }
        let quarter = g.at(0.25).0.unwrap();
        assert!((quarter[2] - pivot[2]).abs() < 1e-4 && (quarter[0] - pivot[0]).abs() > 7.9, "a quarter round: {quarter:?}");
        let end = g.to_pos.unwrap();
        assert!((0..3).all(|i| (end[i] - start[i]).abs() < 1e-4), "once around ends where it began: {end:?}");
        // half way round, queued: the next glide starts from the far side
        let half = App::orbit_glide(pivot, std::f32::consts::PI, start, [0.0, pitch, 50.0], pitch, 50.0, 0.0, 4.0, false);
        let far = half.to_pos.unwrap();
        assert!((far[2] - (pivot[2] - 8.0)).abs() < 1e-4 && (far[0] - pivot[0]).abs() < 1e-4, "{far:?}");
        // a plain glide: straight from one pose to the other
        let plain = Glide { from_pos: [0.0, 0.0, 0.0], to_pos: Some([2.0, 4.0, 6.0]), from: [0.0, 0.0, 60.0], to: [1.0, -0.5, 40.0], t0: 0.0, secs: 1.0, linear: true, orbit: None, path: Vec::new() };
        assert_eq!(plain.at(0.5), (Some([1.0, 2.0, 3.0]), 0.5, -0.25, 50.0));
        let turn = Glide { to_pos: None, ..plain };
        assert_eq!(turn.at(1.0), (None, 1.0, -0.5, 40.0));
    }

    /// A path through several poses: it is at each of them in turn, each leg
    /// the same share of the way; it does not turn a corner at one (the way
    /// it is going just before is the way it goes just after); and it turns
    /// the short way round between two.
    #[test]
    fn a_path_goes_through_its_poses() {
        use super::{Pose, short_way, through};
        let knots: Vec<Pose> = short_way(vec![
            ([0.0, 1.0, 0.0], [0.1, 0.0, 60.0]),
            ([4.0, 1.0, 0.0], [6.1, -0.2, 50.0]),
            ([4.0, 3.0, 5.0], [5.9, -0.4, 40.0]),
            ([-2.0, 2.0, 8.0], [0.2, 0.0, 70.0]),
        ]);
        // (the short way round: 0.1 to 6.1 radians is back 0.28, not on 6)
        assert!((knots[1].1[0] - (6.1 - std::f32::consts::TAU)).abs() < 1e-5, "{:?}", knots[1].1);
        assert!(knots.windows(2).all(|w| (w[1].1[0] - w[0].1[0]).abs() < std::f32::consts::PI));
        let close = |a: Pose, b: Pose| (0..3).all(|n| (a.0[n] - b.0[n]).abs() < 1e-5 && (a.1[n] - b.1[n]).abs() < 1e-4);
        for (i, k) in knots.iter().enumerate() {
            assert!(close(through(&knots, i as f32 / 3.0), *k), "at pose {i}: {:?}", through(&knots, i as f32 / 3.0));
        }
        // across the poses in the middle: no corner
        for i in 1..3 {
            let (at, h) = (i as f32 / 3.0, 1e-3);
            let (a, m, b) = (through(&knots, at - h), through(&knots, at), through(&knots, at + h));
            for n in 0..3 {
                let (before, after) = ((m.0[n] - a.0[n]) / h as f64, (b.0[n] - m.0[n]) / h as f64);
                assert!((before - after).abs() < 0.2, "pose {i}, axis {n}: going {before:.3} before and {after:.3} after");
            }
        }
        // two poses: a straight line
        let two = [knots[0], knots[1]];
        let mid = through(&two, 0.5);
        assert!((mid.0[0] - 2.0).abs() < 1e-9 && (mid.1[2] - 55.0).abs() < 1e-4, "{mid:?}");
        // (and past the ends: the ends)
        assert!(close(through(&knots, 1.5), knots[3]) && close(through(&knots, -1.0), knots[0]));
    }

    /// The wheel's eased step: an even share of what is left each moment,
    /// whatever the frames' length, all of it in the end; and notches in
    /// quick succession, each counted from where the camera is going, stop
    /// as short of the point as the same notches taken one by one.
    #[test]
    fn the_wheel_eases_and_stops_short() {
        use super::{DOLLY_SECS, ease_share, wheel_step};
        // 63% in one time constant, in one frame or in ten
        let one = ease_share(DOLLY_SECS, DOLLY_SECS);
        assert!((one - 0.632).abs() < 1e-3);
        let mut left = 1.0f32;
        for _ in 0..10 {
            left -= left * ease_share(DOLLY_SECS / 10.0, DOLLY_SECS);
        }
        assert!((1.0 - left - one).abs() < 1e-4, "the share does not depend on the frames: {}", 1.0 - left);
        assert!(ease_share(1.0, DOLLY_SECS) > 0.9999 && ease_share(0.0, DOLLY_SECS) == 0.0);
        // one notch: 15% of the distance; back: what puts it on again
        assert!((wheel_step(10.0, 0.0, 1.0) - 1.5).abs() < 1e-5);
        assert!((8.5 - wheel_step(8.5, 0.0, -1.0) - 10.0).abs() < 1e-4, "a notch back from 8.5 m is 10 m off again");
        // forty notches before the camera has moved at all: the steps add
        // up to less than the distance, the same as forty taken in turn
        let (mut going, mut taken) = (0.0f32, 10.0f32);
        for _ in 0..40 {
            going += wheel_step(10.0, going, 1.0);
            taken -= wheel_step(taken, 0.0, 1.0);
        }
        assert!(going < 10.0 && (10.0 - going - taken).abs() < 1e-3, "{going} of 10 m, {taken} left taken in turn");
    }

    #[test]
    fn icon_decodes() {
        let icon = super::icon().expect("assets/icon.png decodes to RGBA");
        assert_eq!(icon.rgba.len(), (icon.width * icon.height * 4) as usize);
    }
}

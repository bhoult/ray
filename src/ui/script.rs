//! RAY_TEST_INPUT: keys, text and clicks at given frames, handed to egui as
//! the window's own events are, and what they led to, logged (tests).
//!
//! Steps are `frame:what`, apart by `;`. What is
//!   Ctrl+K, ArrowDown, Enter...  a key, with its modifiers
//!   =words                       those words typed
//!   @name                        a click on the thing of that name
//!   @@name                       a double click on it
//!   %x,y                         a click in the view, at these shares of its
//!                                width and height
//!   %x,y>x,y                     a drag there with the left button, from the
//!                                first to the second
//! and before a click or a drag, Shift+, Ctrl+ or both: those keys held.
//! The things with names are those that call `mark` as they are drawn. A
//! step begins at its frame, or at the first after it that takes input (egui
//! may draw a frame in two passes, and each counts), and takes up to four;
//! nine frames from its own a line says how things stand.
//!
//! RAY_TEST_WAIT: the frame count of the test hooks stands at given frames
//! until what a check needs has come (the window goes on meanwhile). A test
//! that ran for so many frames of the window measured how fast the machine
//! was: on two busy cores a hundred and fifty of them saw three passes of the
//! renderer, and what the passes were like could not be told. Steps are
//! `frame:what`, apart by `;` (frames at which nothing else is asked for: that
//! would be done again at every frame of the wait). What is
//!   passes=N   N passes of the renderer shown since the wait before (or the
//!              start), of whatever kind: what kind they should be is for the
//!              check to say
//!   flames     no flame shows as a draft any more
//! A wait that ends without says why, and the two are not the same:
//!   test: stalled ...    there was time, and it did not come (a fault)
//!   test: too slow ...   the time was up with the work still going on: the
//!                        check cannot be judged on this machine

use super::{App, looks};
use eframe::egui::{self, Event, Key, Modifiers, PointerButton};
use std::collections::VecDeque;
use std::time::{Duration, Instant};

fn steps() -> &'static [(u32, String)] {
    static STEPS: std::sync::OnceLock<Vec<(u32, String)>> = std::sync::OnceLock::new();
    STEPS.get_or_init(|| parse(&std::env::var("RAY_TEST_INPUT").unwrap_or_default()))
}

fn parse(script: &str) -> Vec<(u32, String)> {
    script.split(';').filter_map(|s| s.split_once(':')).filter_map(|(f, what)| Some((f.trim().parse().ok()?, what.to_string()))).collect()
}

/// A key and its modifiers from `Ctrl+Shift+K`.
fn key(text: &str) -> Option<(Modifiers, Key)> {
    let mut m = Modifiers::NONE;
    let mut parts: Vec<&str> = text.split('+').collect();
    let key = Key::from_name(parts.pop()?)?;
    for p in parts {
        m |= modifier(p)?;
    }
    Some((m, key))
}

fn modifier(name: &str) -> Option<Modifiers> {
    Some(match name {
        "Ctrl" => Modifiers::CTRL | Modifiers::COMMAND,
        "Shift" => Modifiers::SHIFT,
        "Alt" => Modifiers::ALT,
        _ => return None,
    })
}

/// The keys held for a click or a drag (`Shift+@name`), and what that is.
fn held(what: &str) -> (Modifiers, &str) {
    let (mut m, mut rest) = (Modifiers::NONE, what);
    while let Some((k, more)) = rest.split_once('+')
        && let Some(k) = modifier(k)
    {
        (m, rest) = (m | k, more);
    }
    (m, rest)
}

/// Where in the view a click is, or a drag from and to, as shares of it.
fn shares(text: &str) -> Option<(egui::Vec2, Option<egui::Vec2>)> {
    let point = |t: &str| -> Option<egui::Vec2> {
        let (x, y) = t.split_once(',')?;
        Some(egui::vec2(x.trim().parse().ok()?, y.trim().parse().ok()?))
    };
    match text.split_once('>') {
        Some((a, b)) => Some((point(a)?, Some(point(b)?))),
        None => Some((point(text)?, None)),
    }
}

/// Where the thing `name` is drawn (nothing is kept unless a script runs).
pub fn mark(ctx: &egui::Context, name: &str, rect: egui::Rect) {
    if !steps().is_empty() {
        ctx.data_mut(|d| d.insert_temp(egui::Id::new(("script", name)), rect));
    }
}

/// What a wait of RAY_TEST_WAIT is for.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Until {
    Passes(u32),
    Flames,
}

fn waits(text: &str) -> VecDeque<(u32, Until)> {
    parse(text)
        .into_iter()
        .filter_map(|(at, what)| {
            let what = match what.trim().split_once('=') {
                Some(("passes", n)) => Until::Passes(n.trim().parse().ok()?),
                None if what.trim() == "flames" => Until::Flames,
                _ => {
                    eprintln!("test: wait: for {what}?");
                    return None;
                }
            };
            Some((at, what))
        })
        .collect()
}

/// How long a run's waits may take in all, unless RAY_TEST_PATIENCE says
/// (seconds).
const PATIENCE: f32 = 75.0;

/// Window frames in which nothing was being drawn that a wait puts up with:
/// one that has a pass or a flame to come has it by then.
const IDLE: u32 = 300;

/// A renderer that shows nothing for this long hangs: no machine this runs
/// on takes as long for a pass.
const NO_PASS: Duration = Duration::from_secs(30);

/// Processor time after which flames still not in full never will be: the
/// largest a check has (300 million points) takes some 40 seconds of it.
const FLAMES_RAN: f64 = 150.0;

/// Where the waits of RAY_TEST_WAIT are.
struct Waiting {
    left: VecDeque<(u32, Until)>,
    /// the image on show, to know the next one by, and those since the last wait
    image: (u64, u32, usize),
    passes: u32,
    shown: Instant,
    /// the wait in hand: since when, the window frames since then, and those
    /// of them in which nothing was being drawn
    since: Option<Instant>,
    frames: u32,
    idle: u32,
    /// the flames' threads: what they had run as the wait began; when they
    /// were last looked at, what they had run by then and stood ready for
    ran: u64,
    looked: (Instant, u64, u64),
    patience: Duration,
}

impl Waiting {
    fn new() -> Waiting {
        let patience = std::env::var("RAY_TEST_PATIENCE").ok().and_then(|v| v.parse().ok()).unwrap_or(PATIENCE);
        let now = Instant::now();
        Waiting {
            left: waits(&std::env::var("RAY_TEST_WAIT").unwrap_or_default()),
            image: (0, 0, 0),
            passes: 0,
            shown: now,
            since: None,
            frames: 0,
            idle: 0,
            ran: 0,
            looked: (now, 0, 0),
            patience: Duration::from_secs_f32(patience),
        }
    }
}

thread_local! {
    static WAITING: std::cell::RefCell<Waiting> = std::cell::RefCell::new(Waiting::new());
}

/// The processor time the threads of this process whose names `of` picks have
/// had, and the time they stood ready while others had the cores (the
/// scheduler's own counts, nanoseconds; zeros where the system keeps none). A
/// thread is at work when either grows: on a busy machine it may be long
/// before the first does.
pub fn threads_ran(of: impl Fn(&str) -> bool) -> (u64, u64) {
    let mut sum = (0, 0);
    for t in std::fs::read_dir("/proc/self/task").into_iter().flatten().flatten() {
        let read = |what: &str| std::fs::read_to_string(t.path().join(what)).unwrap_or_default();
        if of(read("comm").trim_end()) {
            let counts = read("schedstat");
            let mut n = counts.split_whitespace().map(|v| v.parse::<u64>().unwrap_or(0));
            sum = (sum.0 + n.next().unwrap_or(0), sum.1 + n.next().unwrap_or(0));
        }
    }
    sum
}

/// The threads that draw a flame in full while its draft shows.
fn aside(name: &str) -> bool {
    name.starts_with("flame-aside")
}

impl App {
    /// Whether the frame that begins counts for the test hooks: not while a
    /// wait of RAY_TEST_WAIT goes on (outside tests they all do).
    pub(super) fn frame_counts(&self) -> bool {
        self.test_shot.is_none() || WAITING.with_borrow_mut(|w| self.wait_over(w))
    }

    fn wait_over(&self, w: &mut Waiting) -> bool {
        let now = Instant::now();
        let image = (self.shown_serial, self.stats.samples, self.shown.as_ref().map_or(0, |i| std::sync::Arc::as_ptr(i) as usize));
        if image != w.image {
            (w.image, w.shown) = (image, now);
            w.passes += 1;
        }
        let Some(&(at, until)) = w.left.front() else { return true };
        if self.frames < at {
            return true;
        }
        let since = *w.since.get_or_insert_with(|| {
            (w.frames, w.idle, w.shown) = (0, 0, now);
            let (ran, ready) = threads_ran(aside);
            (w.ran, w.looked) = (ran, (now, ran, ready));
            now
        });
        w.frames += 1;
        let (come, how_far, hopeless) = match until {
            Until::Passes(n) => {
                // (the last view posted is on show, and is not one that goes
                // on gathering samples)
                let done = self.last_job.as_ref().is_none_or(|j| j.live || !j.s.accumulate || !self.stats.traced || self.stats.samples >= j.s.max_samples);
                w.idle += (self.posted == self.shown_serial && done) as u32;
                (w.passes >= n, format!("{} of {n} passes", w.passes), now - w.shown > NO_PASS)
            }
            Until::Flames => {
                if now - w.looked.0 > Duration::from_millis(100) || self.scene.drafts == 0 {
                    let (ran, ready) = threads_ran(aside);
                    w.idle = if (ran, ready) == (w.looked.1, w.looked.2) { w.idle + w.frames } else { 0 };
                    (w.looked, w.frames) = ((now, ran, ready), 0);
                }
                let secs = w.looked.1.saturating_sub(w.ran) as f64 * 1e-9;
                (self.scene.drafts == 0, format!("{} flames still drafts, their threads at it for {secs:.1} s of the processor's", self.scene.drafts), secs > FLAMES_RAN)
            }
        };
        let took = now - since;
        let stalled = w.idle > IDLE || hopeless;
        if !come && !stalled && took < w.patience {
            return false;
        }
        let ms = took.as_millis();
        // (and the view's size, to tell a moving view's fewer pixels by)
        let (vw, vh) = self.render_size;
        if come {
            eprintln!("test: waited {ms} ms at frame {at}: {how_far}; the view {vw}x{vh}");
        } else {
            eprintln!("test: {} at frame {at}: {how_far} in {ms} ms, {} frames of the window with nothing being drawn; the view {vw}x{vh}", if stalled { "stalled" } else { "too slow" }, w.idle);
        }
        w.left.pop_front();
        (w.since, w.passes) = (None, 0);
        w.patience = w.patience.saturating_sub(took);
        true
    }

    pub(super) fn script_input(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        self.desk.script.resize(steps().len(), 0);
        for ((at, what), stage) in steps().iter().zip(&mut self.desk.script) {
            if self.frames < *at || *stage > 5 {
                continue;
            }
            let t = *stage;
            *stage += 1;
            let (modifiers, thing) = held(what);
            let at = |s: egui::Vec2| self.view_rect.min + s * self.view_rect.size();
            if let Some((from, to)) = thing.strip_prefix('%').and_then(shares) {
                raw.modifiers = modifiers;
                let from = at(from);
                let to = to.map(at);
                let button = |pos, pressed| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers };
                match (t, to) {
                    (0, _) => raw.events.push(Event::PointerMoved(from)),
                    (1, None) => raw.events.extend([button(from, true), button(from, false)]),
                    (1, Some(_)) => raw.events.push(button(from, true)),
                    (2 | 3, Some(to)) => raw.events.push(Event::PointerMoved(from + (to - from) * (t - 1) as f32 * 0.5)),
                    (5, Some(to)) => raw.events.push(button(to, false)),
                    _ => {}
                }
            } else if let Some(name) = thing.strip_prefix('@') {
                raw.modifiers = modifiers;
                let (name, double) = name.strip_prefix('@').map_or((name, false), |n| (n, true));
                let Some(rect) = ctx.data(|d| d.get_temp::<egui::Rect>(egui::Id::new(("script", name)))) else {
                    if t == 0 {
                        eprintln!("test: input: nothing called {name} is drawn");
                    }
                    continue;
                };
                let pos = rect.center();
                let button = |pressed| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers };
                match t {
                    0 => raw.events.push(Event::PointerMoved(pos)),
                    // (at once: two clicks further apart than 0.3 s are no
                    // double click, and the machine may be busy)
                    1 if double => raw.events.extend([true, false, true, false].map(button)),
                    1 => raw.events.extend([true, false].map(button)),
                    _ => {}
                }
            } else if t == 0 {
                if let Some(words) = what.strip_prefix('=') {
                    raw.events.push(Event::Text(words.to_string()));
                } else if let Some((modifiers, key)) = key(what) {
                    raw.modifiers = modifiers;
                    raw.events.extend([true, false].map(|pressed| Event::Key { key, physical_key: None, pressed, repeat: false, modifiers }));
                } else {
                    eprintln!("test: input: no key called {what}");
                }
            }
        }
    }

    /// How things stand after each step.
    pub(super) fn script_log(&mut self, ctx: &egui::Context) {
        for (i, (at, what)) in steps().iter().enumerate() {
            if self.frames >= at + 9 && self.desk.script.get(i).is_some_and(|s| *s == 6) {
                self.desk.script[i] = 7;
                let has = ctx.memory(|m| m.focused());
                let keys = match has {
                    None => "none",
                    Some(id) if id == egui::Id::new("browser search") => "the search",
                    Some(id) if id == egui::Id::new("browser name") => "the name",
                    Some(_) => "another",
                };
                let own = self.own_settings();
                let look = looks::LOOKS.iter().find(|l| l.is_on(&own, &self.settings)).map_or("by hand", |l| l.name);
                eprintln!(
                    "test: after {what}: scene {}, {} objects, mode {}, look {look}, browser {}, palette {}, unsaved {}, view {:.0}x{:.0}, focus {keys}, selected {}, document {:08x}",
                    self.path.file_name().unwrap_or_default().to_string_lossy(),
                    self.doc.objects().len(),
                    self.settings.mode.label(),
                    self.file_dialog.as_ref().map_or("closed".into(), |d| d.state()),
                    self.desk.palette.as_ref().map_or("closed".into(), |p| p.state()),
                    self.doc.dirty,
                    self.view_rect.width(),
                    self.view_rect.height(),
                    selected(&self.sel),
                    self.doc.v.get("objects").map_or(0, |o| document(&o.to_string()))
                );
            }
        }
    }
}

/// The nodes selected as RAY_TEST_SELECT has them: `1+3/0`.
fn selected(sel: &super::Selection) -> String {
    let places: Vec<String> = sel.places().iter().map(|(top, sub)| std::iter::once(top).chain(sub).map(usize::to_string).collect::<Vec<_>>().join("/")).collect();
    if places.is_empty() { "nothing".into() } else { places.join("+") }
}

/// What the objects are, in a word to compare (FNV-1a): undone, a scene is
/// the very one it was.
fn document(text: &str) -> u32 {
    text.bytes().fold(0x811c_9dc5, |h, b| (h ^ b as u32).wrapping_mul(0x0100_0193))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scripts_are_read() {
        assert_eq!(parse("20:Ctrl+K; 30:=add box;x"), [(20, "Ctrl+K".to_string()), (30, "=add box".to_string())]);
        assert_eq!(key("Ctrl+Shift+K"), Some((Modifiers::CTRL | Modifiers::COMMAND | Modifiers::SHIFT, Key::K)));
        assert_eq!(key("ArrowDown"), Some((Modifiers::NONE, Key::ArrowDown)));
        assert_eq!(key("Hyper+K"), None);
        assert_eq!(held("Shift+@row lamp + shade"), (Modifiers::SHIFT, "@row lamp + shade"));
        assert_eq!(held("%0.5,0.25"), (Modifiers::NONE, "%0.5,0.25"));
        assert_eq!(shares("0.5,0.25"), Some((egui::vec2(0.5, 0.25), None)));
        assert_eq!(shares("0,0>1,0.5"), Some((egui::vec2(0.0, 0.0), Some(egui::vec2(1.0, 0.5)))));
        assert_eq!(shares("here"), None);
    }

    #[test]
    fn waits_are_read() {
        assert_eq!(waits("69:passes=45; 94:flames;x;7:rain"), [(69, Until::Passes(45)), (94, Until::Flames)]);
    }

    /// A thread's own time is told from the others' by its name, and one that
    /// sleeps has none.
    #[test]
    fn threads_are_timed_by_name() {
        let named = |name: &str, f: fn()| std::thread::Builder::new().name(name.into()).spawn(f).unwrap();
        let _busy = named("at work", || {
            let end = Instant::now() + Duration::from_millis(400);
            while Instant::now() < end {}
        });
        let _idle = named("asleep", || std::thread::sleep(Duration::from_millis(400)));
        let (end, mut work) = (Instant::now() + Duration::from_millis(400), 0);
        while Instant::now() < end && work < 5_000_000 {
            std::thread::sleep(Duration::from_millis(10));
            let (ran, ready) = threads_ran(|n| n == "at work");
            work = ran + ready;
        }
        let (ran, _) = threads_ran(|n| n == "asleep");
        if std::path::Path::new("/proc/self/schedstat").exists() {
            assert!(work >= 5_000_000 && ran < 5_000_000, "{work} ns at work, {ran} ns asleep");
        }
    }
}

//! Frame pacing, measured. RAY_PACE=from-to in the environment (frames of the
//! window) logs, at frame `to`, how evenly the window's frames and the
//! renderer's images came over those frames, how long a view waited from
//! being posted to being on the window, and where the window's own time
//! went. The lines start with `test:`, so tools/gui-test.sh passes them on;
//! with RAY_TEST_HOLD (keys held over frames) they time a view in motion.
//! Images that come late are logged as they come, with what their pass took
//! (RAY_PACE_ALL=1: every moving image), and so is every change of the
//! moving view's resolution.

use std::collections::VecDeque;
use std::time::Instant;

/// The parts of a window frame that are timed, in the order they run.
pub const PARTS: [&str; 6] = ["image", "panels", "view", "logic", "compile", "post"];

pub struct Pace {
    from: u32,
    to: u32,
    on: bool,
    started: Option<Instant>,
    last_frame: Option<Instant>,
    lap: Instant,
    /// milliseconds between the window's frames
    frames: Vec<f32>,
    /// milliseconds each part took, frame by frame
    parts: [Vec<f32>; PARTS.len()],
    /// jobs posted whose image has not been shown: (serial, when)
    posted: VecDeque<(u64, Instant)>,
    /// milliseconds from a job's posting to its first image on the window
    waits: Vec<f32>,
    /// milliseconds between images, and each image's size
    images: Vec<f32>,
    sizes: Vec<[usize; 2]>,
    last_image: Option<Instant>,
    /// the passes the render thread gave up for a newer view
    pub dropped: u64,
    /// the view began to move (its first moving job was posted) and no
    /// moving image has come yet: since when; and the waits so far, ms
    began: Option<Instant>,
    starts: Vec<f32>,
    /// the frames a second the window paces a moving view at, the display's
    /// refresh rate where the desktop said, and the display's size, pixels
    pub rate: (f32, Option<f32>, Option<[u32; 2]>),
}

impl Pace {
    pub fn from_env() -> Option<Pace> {
        let v = std::env::var("RAY_PACE").ok()?;
        let (a, b) = v.split_once('-')?;
        Some(Pace {
            from: a.trim().parse().ok()?,
            to: b.trim().parse().ok()?,
            on: false,
            started: None,
            last_frame: None,
            lap: Instant::now(),
            frames: Vec::new(),
            parts: Default::default(),
            posted: VecDeque::new(),
            waits: Vec::new(),
            images: Vec::new(),
            sizes: Vec::new(),
            last_image: None,
            dropped: 0,
            began: None,
            starts: Vec::new(),
            rate: (0.0, None, None),
        })
    }

    /// A window frame starts: frame `n`.
    pub fn frame(&mut self, n: u32) {
        let now = Instant::now();
        if n == self.to && self.on {
            self.report(now);
        }
        self.on = (self.from..self.to).contains(&n);
        if self.on {
            self.started.get_or_insert(now);
            if let Some(t) = self.last_frame {
                self.frames.push((now - t).as_secs_f32() * 1000.0);
            }
        }
        self.last_frame = Some(now);
        self.lap = now;
    }

    /// The part `part` of the frame (an index into PARTS) ends here.
    pub fn lap(&mut self, part: usize) {
        let now = Instant::now();
        if self.on {
            self.parts[part].push((now - self.lap).as_secs_f32() * 1000.0);
        }
        self.lap = now;
    }

    /// A job went to the render thread.
    pub fn posted(&mut self, serial: u64) {
        self.posted.push_back((serial, Instant::now()));
        // (jobs replaced before they were drawn never show: keep the list short)
        while self.posted.len() > 4096 {
            self.posted.pop_front();
        }
    }

    /// The view began to move: its first moving job goes out.
    pub fn began(&mut self) {
        self.began.get_or_insert_with(Instant::now);
    }

    /// An image of job `serial` reached the window (`live`: of a moving view).
    pub fn image(&mut self, serial: u64, size: [usize; 2], live: bool) {
        let now = Instant::now();
        if live && let Some(t) = self.began.take() {
            let ms = (now - t).as_secs_f32() * 1000.0;
            self.note(|| format!("first moving image {ms:.0} ms after the view began to move"));
            if self.on {
                self.starts.push(ms);
            }
        }
        let mut first = None;
        while self.posted.front().is_some_and(|p| p.0 <= serial) {
            let (s, t) = self.posted.pop_front().unwrap();
            if s == serial {
                first = Some(t);
            }
        }
        if !self.on {
            self.last_image = Some(now);
            return;
        }
        if let Some(t) = first {
            self.waits.push((now - t).as_secs_f32() * 1000.0);
        }
        if let Some(t) = self.last_image {
            self.images.push((now - t).as_secs_f32() * 1000.0);
        }
        self.sizes.push(size);
        self.last_image = Some(now);
    }

    /// Something worth knowing while the frames are timed (a late image, the
    /// moving view's resolution changing): logged with its time.
    pub fn note(&self, what: impl FnOnce() -> String) {
        if self.on {
            let t = self.started.map_or(0.0, |t| t.elapsed().as_secs_f32());
            eprintln!("test: pace {t:7.3} s: {}", what());
        }
    }

    /// The milliseconds since the last image, while timing (0: none before).
    pub fn since_image(&self) -> f32 {
        self.last_image.filter(|_| self.on).map_or(0.0, |t| t.elapsed().as_secs_f32() * 1000.0)
    }

    fn report(&mut self, now: Instant) {
        let secs = self.started.map_or(0.0, |t| (now - t).as_secs_f32()).max(1e-6);
        let size = self.sizes.get(self.sizes.len() / 2).copied().unwrap_or([0, 0]);
        let sizes = {
            let mut s: Vec<usize> = self.sizes.iter().map(|s| s[0] * s[1]).collect();
            s.sort_unstable();
            s.dedup();
            s.len()
        };
        eprintln!(
            "test: pace frames {}-{}: {} window frames in {:.2} s ({:.0} a second), between them {}",
            self.from,
            self.to,
            self.frames.len() + 1,
            secs,
            (self.frames.len() + 1) as f32 / secs,
            spread(&mut self.frames)
        );
        eprintln!(
            "test: pace images: {} ({:.1} a second), {} x {} ({} sizes), between them {}; posted to shown {} ({} views); {} passes dropped",
            self.sizes.len(),
            self.sizes.len() as f32 / secs,
            size[0],
            size[1],
            sizes,
            spread(&mut self.images),
            spread(&mut self.waits),
            self.waits.len(),
            self.dropped
        );
        let (fps, hz, monitor) = self.rate;
        let on = monitor.map_or("a display of unknown size".to_string(), |m| format!("a {} x {} display", m[0], m[1]));
        let says = hz.map_or("the desktop did not say its rate".to_string(), |hz| format!("{hz:.2} Hz, the desktop says"));
        eprintln!("test: pace a moving view is paced at {fps:.2} frames a second (the window is on {on}: {says})");
        if !self.starts.is_empty() {
            eprintln!("test: pace motion began {} times; its first image came after {}", self.starts.len(), spread(&mut self.starts));
        }
        let parts: Vec<String> = PARTS.iter().zip(&mut self.parts).map(|(name, v)| format!("{name} {:.2}/{:.2}", quantile(v, 0.5), quantile(v, 0.99))).collect();
        eprintln!("test: pace window frame parts, median/99th ms: {}", parts.join(", "));
    }
}

/// The value a share `q` of `v` is at or under (sorts `v`).
fn quantile(v: &mut [f32], q: f32) -> f32 {
    if v.is_empty() {
        return 0.0;
    }
    v.sort_unstable_by(f32::total_cmp);
    v[(((v.len() - 1) as f32) * q).round() as usize]
}

/// Median, 95th and 99th percentile and the most, in milliseconds.
fn spread(v: &mut [f32]) -> String {
    format!("{:.1} / {:.1} / {:.1} / {:.1} ms (median / 95% / 99% / most)", quantile(v, 0.5), quantile(v, 0.95), quantile(v, 0.99), quantile(v, 1.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quantiles() {
        let mut v = vec![5.0, 1.0, 3.0, 2.0, 4.0];
        assert_eq!(quantile(&mut v, 0.5), 3.0);
        assert_eq!(quantile(&mut v, 1.0), 5.0);
        assert_eq!(quantile(&mut [], 0.5), 0.0);
    }
}

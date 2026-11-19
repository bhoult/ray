//! The resolution a moving view is drawn at, steered to hold a frame rate.
//!
//! A frame's time grows with its pixels, so while the view (or anything in
//! it) moves, the view is drawn at a fraction of its resolution, picked so
//! that a frame takes the time the frame rate asked for allows; standing
//! still, it is drawn whole again and gathers samples. The fraction moves in
//! steps (a step is a fifth more or fewer pixels), down as soon as frames
//! run late and up only with room to spare, so that it settles instead of
//! hunting, and the same few frame sizes come back.

/// The smallest fraction of the resolution, each way (a 25th of the pixels):
/// below it the picture is too coarse to steer by, and the frame rate falls
/// instead.
pub const MIN_SCALE: f32 = 0.2;

/// One step of the fraction: the eighth root of two (eight steps halve it).
const STEP: f32 = 1.090_507_7;

/// Frames at a fraction, with time to spare, before it goes up (down is at
/// once: a late frame shows, a coarser one hardly).
const UP_AFTER: u32 = 8;

/// The share of a frame's time the render may take: the rest is the
/// window's (the image handed over and drawn).
pub const SHARE: f32 = 0.85;

pub struct Motion {
    /// the fraction of the still view's resolution, each way, a moving view
    /// is drawn at
    pub scale: f32,
    /// the moving frames' time at this fraction, smoothed (milliseconds), and
    /// how many went into it
    ms: f32,
    n: u32,
    /// the fraction changed: the next frame's time is not counted (a frame
    /// of a new size is the first into a new buffer)
    fresh: bool,
    /// what the still view's last pass took, the whole resolution (0: none
    /// timed yet)
    still_ms: f32,
}

impl Default for Motion {
    fn default() -> Motion {
        Motion { scale: 1.0, ms: 0.0, n: 0, fresh: false, still_ms: 0.0 }
    }
}

/// The largest step of the fraction at or under `scale`, within `MIN_SCALE`
/// and `most`.
fn step_under(scale: f32, most: f32) -> f32 {
    let most = most.clamp(MIN_SCALE, 1.0);
    if scale >= most {
        return most;
    }
    // (steps count down from the whole resolution)
    let k = (-(scale.max(1e-3)).ln() / STEP.ln()).ceil();
    STEP.powf(-k).clamp(MIN_SCALE, most)
}

impl Motion {
    /// A moving frame at the fraction in use took `ms` milliseconds on the
    /// render thread; `budget` is what the frame rate allows it, `most` the
    /// largest fraction the settings allow.
    pub fn frame(&mut self, ms: f32, budget: f32, most: f32) {
        if !(ms > 0.0 && budget > 0.0) {
            return;
        }
        if std::mem::take(&mut self.fresh) {
            return;
        }
        self.ms = if self.n == 0 { ms } else { self.ms + (ms - self.ms) * 0.35 };
        self.n += 1;
        let most = most.clamp(MIN_SCALE, 1.0);
        // late (one frame far over, or over on average): fewer pixels at
        // once, as many fewer as the time is over
        let late = if ms > budget * 1.6 { ms } else { self.ms };
        if late > budget * 1.1 {
            let to = step_under(self.scale * (budget * 0.92 / late).sqrt(), most);
            if to < self.scale {
                self.set(to);
                return;
            }
        }
        // room to spare, for a few frames now: more pixels, to where they
        // should take nine tenths of the time
        if self.n >= UP_AFTER && self.ms < budget * 0.72 && self.scale < most {
            let to = step_under(self.scale * (budget * 0.9 / self.ms).sqrt(), most);
            if to > self.scale {
                self.set(to);
            }
        }
        if self.scale > most {
            self.set(most);
        }
    }

    /// A pass of the still view, the whole resolution, took `ms`.
    pub fn still(&mut self, ms: f32) {
        if ms > 0.0 {
            self.still_ms = ms;
        }
    }

    /// The view starts to move. What the still view's last pass took says
    /// what a frame at the fraction in use would take, by its pixels: if
    /// that is far from the time allowed (the view changed since it last
    /// moved: closer to a fractal, another scene, a window made larger),
    /// the fraction starts where it should fit, not where it was.
    pub fn start(&mut self, budget: f32, most: f32) {
        if !(self.still_ms > 0.0 && budget > 0.0) {
            return;
        }
        let expect = self.still_ms * self.scale * self.scale;
        if expect > budget * 1.3 || expect < budget * 0.5 {
            let to = step_under((budget * 0.9 / self.still_ms).sqrt(), most);
            if to != self.scale {
                self.set(to);
            }
        }
        self.fresh = false;
    }

    fn set(&mut self, scale: f32) {
        self.scale = scale;
        self.n = 0;
        self.fresh = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A renderer whose frame takes `fixed` ms plus `per` ms for the whole
    /// resolution's pixels.
    fn run(m: &mut Motion, frames: usize, fixed: f32, per: f32, budget: f32, most: f32) -> Vec<f32> {
        (0..frames)
            .map(|_| {
                let ms = fixed + per * m.scale * m.scale;
                m.frame(ms, budget, most);
                m.scale
            })
            .collect()
    }

    #[test]
    fn settles_under_the_budget_and_stays() {
        // 91 ms at the whole resolution (a 4K view of the showcase), 60
        // frames a second asked for
        let budget = 1000.0 / 60.0 * SHARE;
        let mut m = Motion::default();
        m.still(91.0);
        m.start(budget, 1.0);
        assert!(m.scale < 0.5, "starts from the still frame's time: {}", m.scale);
        let scales = run(&mut m, 60, 1.0, 90.0, budget, 1.0);
        let last = *scales.last().unwrap();
        assert!(scales[20..].iter().all(|&s| s == last), "it hunts: {scales:?}");
        let ms = 1.0 + 90.0 * last * last;
        assert!(ms <= budget * 1.1 && ms > budget * 0.6, "{ms} ms of {budget}");
    }

    #[test]
    fn follows_the_scene_both_ways() {
        let budget = 1000.0 / 60.0 * SHARE;
        let mut m = Motion::default();
        run(&mut m, 30, 1.0, 90.0, budget, 1.0);
        let heavy = m.scale;
        // a lighter view: back up, to the whole resolution when it fits
        run(&mut m, 60, 1.0, 8.0, budget, 1.0);
        assert_eq!(m.scale, 1.0);
        // heavier again: down within a few frames
        let down = run(&mut m, 6, 1.0, 90.0, budget, 1.0);
        assert!(down[3] <= heavy * STEP, "{down:?} against {heavy}");
        // the view came closer to something costly while it stood: the
        // first moving frame is already small
        m.still(400.0);
        m.start(budget, 1.0);
        assert!(m.scale <= 0.2 * STEP, "{}", m.scale);
        // and a time much like the last changes nothing
        let was = m.scale;
        m.still(budget / (was * was));
        m.start(budget, 1.0);
        assert_eq!(m.scale, was);
    }

    #[test]
    fn keeps_to_its_limits() {
        let budget = 1000.0 / 60.0 * SHARE;
        let mut m = Motion::default();
        // far too slow whatever the size: the floor, not below
        run(&mut m, 20, 200.0, 2000.0, budget, 1.0);
        assert_eq!(m.scale, MIN_SCALE);
        // the settings' ceiling
        let mut m = Motion::default();
        run(&mut m, 40, 0.1, 1.0, budget, 0.5);
        assert_eq!(m.scale, 0.5);
        assert_eq!(step_under(0.7, 1.0), STEP.powi(-5));
        assert_eq!(step_under(2.0, 1.0), 1.0);
    }
}

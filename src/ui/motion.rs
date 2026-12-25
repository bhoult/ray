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
/// instead. In a large view a fifth is still many pixels (642 x 391 of a
/// 4K view), more than it takes to steer by, and a scene far too slow for
/// them was left at a few frames a second (nurbs-booleans: 250 ms a frame,
/// four a second). There, where frames at a fifth would take over twice
/// the time allowed (under half the frame rate), the fraction goes on down
/// to the one that makes MIN_PIXELS, a tenth each way at the least (321 x
/// 196 of a 4K view). A scene that nearly holds the rate at a fifth stays
/// at a fifth: tried, going lower took a third of the bonsai's pixels for
/// no more pictures a second. (Or a single step under it, where its frames
/// are only a little late and that step mends them: `Motion::fit`.)
pub const MIN_SCALE: f32 = 0.2;
pub const MIN_SCALE_LARGE: f32 = 0.1;
pub const MIN_PIXELS: f32 = 48_000.0;
/// (frames take twice the time at a fifth when they fit it at this share
/// of a fifth)
const HALF_RATE: f32 = 0.67;

/// One step of the fraction: the eighth root of two (eight steps halve it).
const STEP: f32 = 1.090_507_7;

/// Frames at a fraction, with time to spare, before it goes up (down is at
/// once: a late frame shows, a coarser one hardly).
const UP_AFTER: u32 = 8;

/// The share of a frame's time the render may take: the rest is the
/// window's (the image handed over and drawn).
pub const SHARE: f32 = 0.85;

/// Frames are late when they take, on average, more than this of the time
/// allowed them. (It was a tenth more: a fraction whose frames took 1.0 to
/// 1.1 of it was kept, and in a 4K view, where the window's part is the
/// largest, one frame in ten then missed its beat: 52 pictures a second
/// instead of 59, in a quarter of the runs.)
const LATE: f32 = 1.0;

/// After frames ran late at a fraction, it is not gone back up to for this
/// many moving frames (half a second at 60 a second), and for twice as many
/// each time it is tried again and they run late again, up to HOLD_MOST.
/// Without this the fraction went up again after UP_AFTER good frames at the
/// lower one, met the same late frames, and came down, several times a
/// second: a frame's time is not always its pixels' (at one size the GPU
/// took 25 ms instead of 4 every third frame, at the next size down never).
const HOLD_FIRST: u32 = 30;
const HOLD_MOST: u32 = 240;

/// The pixels the first frame of a scene has at most, when nothing is known
/// of what its frames take (`Motion::unknown`), and the smallest fraction
/// of the resolution that makes: a view of up to 740,000 pixels is drawn
/// whole (nine tenths of its resolution or more would do: not worth a
/// coarser frame), a 4K one at 0.3 each way. Drawn whole, the first picture of a
/// 4K view took 0.2 to 0.7 s (the CPU alone, while the GPU's shader is
/// built), with nothing to see meanwhile; and a view moved at once did so
/// in frames that long.
pub const FIRST_PIXELS: f32 = 600_000.0;
pub const FIRST: f32 = 0.25;

/// The beat a moving view's jobs go out on: with the last one out at
/// `last`, whether the next may go now, and the time it then counts as
/// gone at. None: not yet (its beat, `last + tick`, is still to come);
/// `at_once`: it does not wait for its beat (a screenshot waits for it).
/// On its beat when it is not far behind, so the beat does not drift; a
/// job gone before its beat or long after it starts the beat anew from
/// now. (One gone before its beat used to count as gone on it: a
/// screenshot taken while the view moved, a job every window frame for
/// seconds, put the next beat seconds ahead, and the moving view stood
/// still for as long afterwards.)
pub fn beat(last: std::time::Instant, now: std::time::Instant, tick: std::time::Duration, at_once: bool) -> Option<std::time::Instant> {
    let due = last + tick;
    if now + std::time::Duration::from_micros(500) < due {
        return at_once.then_some(now);
    }
    Some(if now < due + tick / 2 { due } else { now })
}

/// The least a scene that moves by itself is drawn at for long, as a
/// fraction of the resolution each way. A moving view holds the frame rate
/// at whatever fraction that takes, down to a fifth or a tenth, and for a
/// view the user is moving that is the right price: it lasts as long as the
/// movement. A scene that moves by itself (an emitter's copies in flight,
/// a sea's waves) never stops, and a fifth of the resolution for good was
/// the wrong price for smooth waves: the bonsai, whose lake moves, stood at
/// 642 x 391 of a 4K view. So where only the scene moves and the frame rate
/// would take the view under SELF_UNDER, it is drawn at SELF_FLOOR instead
/// and given as many beats as a frame at that takes (`beats`): fewer
/// pictures a second, each of the scene as it is then.
pub const SELF_FLOOR: f32 = 0.4;
/// (a little under the floor is let be: a scene that holds the rate at
/// 0.36 would get half the pictures for a ninth more of the resolution)
pub const SELF_UNDER: f32 = 0.34;
/// The most beats a frame at the floor is given (ten pictures a second on
/// a 60 Hz display; a scene slower than that is as slow as it is).
pub const SELF_BEATS: u32 = 6;
/// The share of what fewer beats would allow that a frame must fit in
/// before it is given fewer.
const SELF_ROOM: f32 = 0.95;
/// The share of its beats under which a frame has room for a step more of
/// the resolution (a step is a fifth more pixels: from here it takes four
/// fifths of the time at the most).
const SELF_SPARE: f32 = 0.68;

/// What the render may take of a frame given `k` beats, where one beat
/// allows it `budget` (SHARE of the beat: the window's part comes once).
pub fn allowed(k: u32, budget: f32) -> f32 {
    budget * (1.0 + (k.max(1) - 1) as f32 / SHARE)
}

/// The beats a frame at the floor fraction is given: `k` now, such a
/// frame taking `ms` (the middle of the last few), one beat allowing
/// `budget`. As many more as it takes when frames run late, one fewer when
/// they would fit that with a little room (SELF_ROOM), so that a time at
/// the edge does not send it back and forth.
pub fn beats(k: u32, ms: f32, budget: f32) -> u32 {
    let mut k = k.clamp(1, SELF_BEATS);
    if !(ms > 0.0 && budget > 0.0) {
        return k;
    }
    while k < SELF_BEATS && ms > allowed(k, budget) * LATE {
        k += 1;
    }
    if k > 1 && ms < allowed(k - 1, budget) * SELF_ROOM {
        k -= 1;
    }
    k
}

/// The floor under a scene that moves by itself (SELF_FLOOR): whether it
/// holds, the beats its frames are given, and the steps above the floor
/// that those beats leave time for.
///
/// Fewer beats come first, then more pixels: a frame at the floor is given
/// as few beats as it fits (`beats`); what is left of them goes to a larger
/// fraction, a step at a time while frames have room to spare, and back
/// when they run late. Drawn above the floor, a frame no longer says what
/// one at the floor would take, so fewer beats are tried when its time, by
/// its pixels, says they would hold; where that was wrong (a part of a
/// frame's time is not its pixels'), it is not tried again until frames
/// at as many steps are a good deal quicker than they were then.
#[derive(Default)]
pub struct Paced {
    /// the floor holds: frames are drawn at `fraction`, one every `k` beats
    pub on: bool,
    pub k: u32,
    /// steps of the fraction above the floor
    pub up: u32,
    /// the last such frames' times at this fraction (milliseconds), and how
    /// many there were (the first of them not timed)
    recent: [f32; 5],
    n: u32,
    /// frames in a row, of the scene moving by itself, at a fraction under
    /// SELF_UNDER
    under: u32,
    /// decisions in a row that found room for more pixels
    room: u32,
    /// fewer beats are being tried, at the floor: from how many steps
    /// above it, where frames took what (None: not); and the same of the
    /// last time they were tried and did not hold
    trying: Option<(u32, f32)>,
    tried: Option<(u32, f32)>,
}

impl Paced {
    /// The floor fraction where the settings allow `most` at the most.
    pub fn floor(most: f32) -> f32 {
        SELF_FLOOR.min(most)
    }

    /// The fraction its frames are drawn at: the floor and `up` steps.
    pub fn fraction(&self, most: f32) -> f32 {
        (Paced::floor(most) * STEP.powi(self.up as i32)).min(most)
    }

    /// A frame of a scene moving by itself was drawn the usual way, at the
    /// fraction `scale` the frame rate takes. Under SELF_UNDER (of the
    /// floor, where the settings allow less) for longer than the fraction
    /// dips after a late frame (HOLD_FIRST frames), the floor takes over:
    /// two beats to begin with, and as many more as its frames then take
    /// (by the pixels it would be more than they need: a part of a frame's
    /// time is not its pixels').
    /// Not where its frames are `gathered` into a sharper picture: that is
    /// not coarse, and half the pictures would be a price for nothing.
    pub fn watch(&mut self, scale: f32, most: f32, gathered: bool) {
        if gathered || scale >= Paced::floor(most) * (SELF_UNDER / SELF_FLOOR) {
            self.under = 0;
            return;
        }
        self.under += 1;
        if self.under > HOLD_FIRST && !self.on {
            *self = Paced { on: true, k: 2, ..Paced::default() };
        }
    }

    /// The view is moved, or changed (no longer the scene alone): the count
    /// starts over; and the floor, if it holds, is let go where the frame
    /// rate's fraction is no longer under it (`scale`: the controller's,
    /// which such frames steer).
    pub fn moved(&mut self, scale: f32, most: f32) {
        self.under = 0;
        if self.on && scale >= Paced::floor(most) * (SELF_UNDER / SELF_FLOOR) {
            *self = Paced::default();
        }
    }

    /// The steps above the floor, another fraction (a frame of a new size
    /// is the first into its buffers: the times start over).
    fn step_to(&mut self, up: u32) {
        (self.up, self.n, self.room) = (up, 0, 0);
    }

    /// A frame at `fraction` took `ms`, one beat allowing `budget`: the
    /// beats and the fraction follow the middle of the last few such times
    /// (one slow frame says nothing). True when frames at the floor fit a
    /// single beat with room: the floor is let go, and the frame rate's
    /// fraction goes on from it.
    pub fn frame(&mut self, ms: f32, budget: f32, most: f32) -> bool {
        if !(self.on && ms > 0.0 && budget > 0.0) {
            return false;
        }
        self.n += 1;
        if self.n == 1 {
            return false;
        }
        let timed = (self.n - 1) as usize;
        self.recent[(timed - 1) % self.recent.len()] = ms;
        if timed < 3 {
            return false;
        }
        let mut last = self.recent;
        let last = &mut last[..timed.min(self.recent.len())];
        last.sort_by(f32::total_cmp);
        // (the middle of them; and the slowest but one, which is over the
        // time when two of the last five were: one slow frame is none)
        let (middle, slow) = (last[last.len() / 2], last[last.len().saturating_sub(2)]);
        let (floor, at, fits) = (Paced::floor(most), self.fraction(most), allowed(self.k, budget));
        // (the steps that make `fraction` or less)
        let steps = |fraction: f32| ((fraction / floor).max(1.0).ln() / STEP.ln() + 1e-3).floor() as u32;
        if self.up > 0 && slow > fits * LATE {
            // late above the floor, two frames of the last few: fewer
            // pixels, as many fewer as the time is over
            self.step_to(steps(at * (fits * 0.92 / slow).sqrt()).min(self.up - 1));
            self.trying = None;
            return false;
        }
        if middle > fits * LATE {
            // late at the floor: more beats (fewer, if they were being
            // tried, do not hold)
            self.k = beats(self.k, middle, budget);
            self.tried = self.trying.take().or(self.tried);
            self.room = 0;
            return false;
        }
        // (fewer beats, tried, hold)
        if self.trying.take().is_some() {
            self.tried = None;
        }
        if self.up == 0 && self.k == 1 && middle < budget * SELF_ROOM {
            *self = Paced::default();
            return true;
        }
        // fewer beats come before more pixels: at the floor, by what its
        // frames take; above it, by what one there would take by its pixels
        // (and a tenth, the part of a frame's time that is not its pixels')
        let fewer = allowed(self.k.max(2) - 1, budget) * SELF_ROOM;
        if self.k > 1 && self.up == 0 && middle < fewer {
            self.k -= 1;
            self.room = 0;
            return false;
        }
        // (not where that was tried and did not hold, until frames at as
        // many steps or more take a good deal less than they did then: the
        // reckoning itself falls as the fraction rises, where a part of
        // the time is not the pixels')
        let reckoned = middle * (floor / at).powi(2) * 1.1;
        if self.k > 1 && self.up > 0 && reckoned < fewer && self.tried.is_none_or(|(up, ms)| self.up >= up && middle < ms * 0.85) {
            self.trying = Some((self.up, middle));
            self.k -= 1;
            self.step_to(0);
            return false;
        }
        // room to spare within the beats, for a few frames now, the slower
        // of them too: more pixels, to where those should take four fifths
        // of the time. (A frame every few beats has no later one to hide
        // behind, and a scene's frames differ: the bonsai's take 35 to 45
        // ms at the floor from one to the next. Stepped up by the middle
        // of them to nine tenths, one in twenty missed its beat.)
        if slow < fits * SELF_SPARE && at < most {
            self.room += 1;
            let to = steps((at * (fits * 0.82 / slow).sqrt()).min(most));
            if self.room >= UP_AFTER && to > self.up {
                self.step_to(to);
            }
        } else {
            self.room = 0;
        }
        false
    }
}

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
    /// a moving frame has been timed (ever)
    timed: bool,
    /// the fraction frames last ran late at (infinite: none): not gone up
    /// to for `hold` more moving frames, then tried again, alone; `held`:
    /// how long the hold was; `retry`: it is being tried again now
    ceiling: f32,
    hold: u32,
    held: u32,
    retry: bool,
    /// the fraction it last went up from (frames were in time there), and
    /// the frames since it did
    good: f32,
    up_for: u32,
    /// nothing is known yet of what this scene's frames take: the fraction
    /// is the one that makes FIRST_PIXELS of the view (`first_fits`), and
    /// the first frame timed at it says where to go on
    first: bool,
    /// the smallest fraction for the view there is (MIN_SCALE; less in a
    /// large one: MIN_PIXELS)
    floor: f32,
}

impl Default for Motion {
    fn default() -> Motion {
        Motion { scale: 1.0, ms: 0.0, n: 0, fresh: false, still_ms: 0.0, timed: false, ceiling: f32::INFINITY, hold: 0, held: 0, retry: false, good: 0.0, up_for: u32::MAX, first: false, floor: MIN_SCALE }
    }
}

/// The largest step of the fraction at or under `scale`, within `floor`
/// (the smallest there is for the view: `Motion::floor`) and `most`.
fn step_floor(scale: f32, floor: f32, most: f32) -> f32 {
    let most = most.clamp(floor, 1.0);
    if scale >= most {
        return most;
    }
    // (steps count down from the whole resolution)
    let k = (-(scale.max(1e-3)).ln() / STEP.ln()).ceil();
    STEP.powf(-k).clamp(floor, most)
}

/// `step_floor` in a small view.
#[cfg(test)]
fn step_under(scale: f32, most: f32) -> f32 {
    step_floor(scale, MIN_SCALE, most)
}

impl Motion {
    /// For a scene just opened (or the viewer just started): nothing is
    /// known of what its frames take, so the first frame of a large view
    /// is drawn coarse (`first_fits`), a picture at once, and what that
    /// takes says the fraction to go on at.
    pub fn unknown() -> Motion {
        Motion { first: true, ..Motion::default() }
    }

    /// Whether nothing is known yet of what the scene's frames take.
    pub fn first(&self) -> bool {
        self.first
    }

    /// The first moving frame of a scene nothing was known of took `ms`,
    /// drawn with the share `pixels` of the view's pixels (the fraction in
    /// use squared; or all of them, for a screenshot that was waiting):
    /// the fraction at which frames fit the time.
    pub fn first_frame(&mut self, ms: f32, pixels: f32, budget: f32, most: f32) {
        if !(self.first && ms > 0.0 && budget > 0.0 && pixels > 0.0) {
            return;
        }
        self.first = false;
        self.timed = true;
        self.set(self.fit((budget * 0.9 * pixels / ms).sqrt(), most));
    }

    /// While nothing is known of the scene's frames: the fraction for a
    /// view of `pixels`, the largest step that makes FIRST_PIXELS or fewer
    /// (FIRST at the least, `most` at the most). Asked before every frame,
    /// as the view's size settles; nothing once a frame has been timed.
    pub fn first_fits(&mut self, pixels: usize, most: f32) {
        // (and the smallest fraction there is for a view of this size)
        self.floor = (MIN_PIXELS / pixels.max(1) as f32).sqrt().clamp(MIN_SCALE_LARGE, MIN_SCALE);
        if self.first {
            let k = (FIRST_PIXELS / pixels.max(1) as f32).sqrt();
            self.scale = step_floor(if k >= 0.9 { 1.0 } else { k.max(FIRST) }, self.floor, most);
        }
    }

    /// The smallest fraction a moving view of the size last asked about
    /// (`first_fits`) is drawn at.
    pub fn floor(&self) -> f32 {
        self.floor
    }

    /// The step for frames that would fit their time at the fraction `k`:
    /// the largest at or under it, down to a fifth; under a fifth only
    /// where a fifth would run at under half the rate (MIN_SCALE), then
    /// down to the view's floor. Once under a fifth it comes up only as
    /// far as frames fit: back at a fifth they would be late again, at
    /// most twice over, and stay so.
    ///
    /// And one step under a fifth, in a large view, where frames at a
    /// fifth are a little late and would fit a step lower (`k` is that
    /// step or more): fractals3 in a 4K view sat at a fifth with a third
    /// of its frames a twentieth over, 56 pictures a second and one in
    /// twenty a beat late; a step lower it has 59, on the beat. Frames
    /// further over than a step mends stay at a fifth as before, and from
    /// that step it goes no lower unless a fifth would be at half the rate.
    fn fit(&self, k: f32, most: f32) -> f32 {
        let under = self.scale < MIN_SCALE * 0.999;
        let low = (MIN_SCALE / STEP).max(self.floor);
        if self.floor < MIN_SCALE && self.scale >= low * 0.999 && (MIN_SCALE * HALF_RATE..MIN_SCALE).contains(&k) {
            return if (k >= low * 0.999 || under) && most >= MIN_SCALE { low } else { step_floor(k, MIN_SCALE, most) };
        }
        if self.floor >= MIN_SCALE || k >= MIN_SCALE || (!under && k >= MIN_SCALE * HALF_RATE) {
            step_floor(k, MIN_SCALE, most)
        } else {
            step_floor(k, self.floor, most)
        }
    }

    /// A moving frame at the fraction in use took `ms` milliseconds on the
    /// render thread; `budget` is what the frame rate allows it, `most` the
    /// largest fraction the settings allow.
    pub fn frame(&mut self, ms: f32, budget: f32, most: f32) {
        if !(ms > 0.0 && budget > 0.0) {
            return;
        }
        self.timed = true;
        self.hold = self.hold.saturating_sub(1);
        self.up_for = self.up_for.saturating_add(1);
        if self.first {
            // the first frame of the scene, drawn coarse: by its pixels,
            // the fraction at which frames fit the time
            self.first_frame(ms, self.scale * self.scale, budget, most);
            return;
        }
        if std::mem::take(&mut self.fresh) {
            return;
        }
        self.ms = if self.n == 0 { ms } else { self.ms + (ms - self.ms) * 0.35 };
        self.n += 1;
        let most = most.clamp(self.floor, 1.0);
        // in time for a while where frames ran late before: they no longer do
        if self.scale >= self.ceiling * 0.999 && self.n >= 2 * UP_AFTER && self.ms <= budget * LATE && ms <= budget * 1.6 {
            (self.ceiling, self.held, self.retry) = (f32::INFINITY, 0, false);
        }
        // late (one frame far over, or over on average): fewer pixels at
        // once, as many fewer as the time is over; and not back up to this
        // fraction for a while
        let late = if ms > budget * 1.6 { ms } else { self.ms };
        if late > budget * LATE {
            let mut to = self.fit(self.scale * (budget * 0.92 / late).sqrt(), most);
            // (just come up from a fraction that was in time: back to that
            // one, not lower)
            if self.up_for <= 2 * UP_AFTER && self.good < self.scale {
                to = to.max(self.good);
            }
            if to < self.scale {
                // tried again where frames ran late before, and they did
                // again: longer until the next try
                let again = self.retry && self.scale >= self.ceiling * 0.999;
                self.held = if again { (self.held * 2).clamp(HOLD_FIRST, HOLD_MOST) } else { HOLD_FIRST };
                (self.ceiling, self.hold, self.retry) = (self.scale, self.held, false);
                self.set(to);
                return;
            }
        }
        // room to spare, for a few frames now: more pixels, to where they
        // should take nine tenths of the time (short of where frames ran
        // late a moment ago)
        if self.n >= UP_AFTER && self.ms < budget * 0.72 && self.scale < most {
            // (short of where frames ran late while that holds; then up to
            // there and no further until frames are in time there)
            let below = match self.ceiling.is_finite() {
                true if self.hold > 0 => step_floor(self.ceiling * 0.999, self.floor, most),
                true => self.ceiling.min(most),
                false => most,
            };
            let to = self.fit(self.scale * (budget * 0.9 / self.ms).sqrt(), most).min(below);
            if to > self.scale {
                self.retry = to >= self.ceiling * 0.999;
                (self.good, self.up_for) = (self.scale, 0);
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

    /// A pass of the still view took `ms`, but a moving frame is drawn
    /// another way (a path-traced view moves in direct light): it takes no
    /// longer than that, which is something to start from the first time
    /// the view moves; after that, motion starts at the fraction it last
    /// had.
    pub fn still_unlike(&mut self, ms: f32) {
        self.still_ms = if self.timed { 0.0 } else { ms.max(0.0) };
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
        // (a still pass has been timed: that says more than a first frame)
        self.first = false;
        let expect = self.still_ms * self.scale * self.scale;
        if expect > budget * 1.3 || expect < budget * 0.5 {
            let to = self.fit((budget * 0.9 / self.still_ms).sqrt(), most);
            if to != self.scale {
                self.set(to);
            }
        }
        self.fresh = false;
    }

    /// Frames at the fraction `scale` are known to fit their time (they
    /// were drawn so, for a scene moving by itself: `Paced`): the fraction
    /// goes on from the step at or under it, with nothing held against
    /// going up.
    pub fn go_on_at(&mut self, scale: f32, most: f32) {
        (self.ceiling, self.hold, self.held, self.retry) = (f32::INFINITY, 0, 0, false);
        (self.first, self.timed) = (false, true);
        self.set(self.fit(scale, most));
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

    /// The beats a frame at the floor is given follow what it takes: as
    /// many as it needs when it runs late, one fewer only when it would fit
    /// that with room, so a time near the edge keeps the beats it has; six
    /// at the most.
    #[test]
    fn beats_follow_the_time_and_do_not_flip() {
        let budget = 1000.0 / 60.0 * SHARE;
        assert!((allowed(1, budget) - budget).abs() < 1e-3 && (allowed(2, budget) - (budget + 1000.0 / 60.0)).abs() < 1e-3);
        // showcase at the floor of a 4K view takes 20 ms: two beats, and stays
        assert_eq!((beats(1, 20.6, budget), beats(2, 20.6, budget), beats(3, 20.6, budget)), (2, 2, 2));
        // the bonsai 42 ms: three
        assert_eq!((beats(2, 42.3, budget), beats(3, 42.3, budget), beats(6, 42.3, budget)), (3, 3, 5));
        assert_eq!(beats(5, 42.3, budget), 4, "one fewer at a time");
        // near the edge of a beat: neither up from one nor down from two
        for ms in [13.5, 13.8, 14.1] {
            assert_eq!((beats(1, ms, budget), beats(2, ms, budget)), (1, 2), "{ms} ms");
        }
        assert_eq!((beats(2, 13.0, budget), beats(1, 14.5, budget)), (1, 2));
        // slower than six beats: six, and as slow as it is
        assert_eq!((beats(1, 500.0, budget), beats(6, 500.0, budget)), (6, 6));
        // nothing timed: as it was
        assert_eq!((beats(3, 0.0, budget), beats(0, 20.0, budget), beats(9, 0.0, budget)), (3, 2, 6));
    }

    /// With the floor holding, frames taking what a model of the scene says
    /// they take at the fraction drawn (`fixed` + `pixels` at the floor,
    /// milliseconds): the beats and steps above the floor after `frames`
    /// of them, how many times fewer beats were tried and did not hold,
    /// and whether the floor was let go.
    fn settle(fixed: f32, pixels: f32, hz: f32, frames: u32) -> (u32, u32, u32, bool) {
        let budget = 1000.0 / hz * SHARE;
        let mut p = Paced { on: true, k: 2, ..Paced::default() };
        let (mut failed, mut gone) = (0, false);
        for _ in 0..frames {
            let (k, trying) = (p.k, p.trying.is_some());
            let ms = fixed + pixels * (p.fraction(1.0) / SELF_FLOOR).powi(2);
            if p.frame(ms, budget, 1.0) {
                gone = true;
                break;
            }
            failed += (trying && p.k > k) as u32;
        }
        (p.k, p.up, failed, gone)
    }

    /// The time a frame's beats leave goes to more pixels, a step at a time
    /// and no further than fits; fewer beats come first, and where they
    /// were tried by the pixels and did not hold, they are not tried again.
    #[test]
    fn the_floors_beats_and_what_they_leave() {
        // showcase in a 4K view at 60: 20.6 ms at the floor. Two beats, and
        // a step more of the resolution in what they leave (24 ms of 31)
        assert_eq!(settle(1.0, 19.6, 60.0, 400), (2, 1, 0, false));
        // (the same scene twice as quick: by the pixels one beat holds the
        // floor from a step up, it is tried, it holds, and the floor is
        // let go)
        assert!(settle(0.5, 9.8, 60.0, 400).3);
        // the bonsai: 42 ms. Three beats at 60 (48 ms), two at 30 (62),
        // and no room in either for a step more
        assert_eq!(settle(5.0, 37.3, 60.0, 400), (3, 0, 0, false));
        assert_eq!(settle(5.0, 37.3, 30.0, 400), (2, 0, 0, false));
        // night's sparks, 16 ms at the floor: two beats, and two steps
        assert_eq!(settle(1.0, 15.2, 60.0, 400), (2, 2, 0, false));
        // a scene whose time is hardly its pixels' (15 ms at the floor, 13
        // of them whatever the size): two beats, and nearly the whole
        // resolution in them. By its pixels one beat would hold the floor;
        // tried once, it does not, and is not tried again (the reckoning
        // falls further with every step up, and would say so each time)
        let (k, up, failed, gone) = settle(13.0, 2.0, 60.0, 1200);
        assert!((k, failed, gone) == (2, 1, false) && up >= 8, "{k} beats, {up} steps, fewer beats tried in vain {failed} times");
        // a light one (8 ms at the floor): one beat with room, and the
        // floor is let go
        assert!(settle(0.5, 8.0, 60.0, 400).3);
        // slower than six beats at the floor: six, at the floor
        assert_eq!(settle(20.0, 200.0, 60.0, 400), (6, 0, 0, false));
    }

    /// The floor takes over when the frame rate's fraction stays under it
    /// for longer than a dip lasts, not for a dip; its beats then follow
    /// its frames' times; it is let go when frames at it fit one beat with
    /// room, or when the view was moved to where the frame rate holds more.
    #[test]
    fn the_floor_under_a_scene_that_moves_by_itself() {
        let budget = 1000.0 / 60.0 * SHARE;
        let mut p = Paced::default();
        // a little under the floor is let be, however long
        for _ in 0..200 {
            p.watch(0.353, 1.0, false);
        }
        assert!(!p.on);
        // a dip after a late frame (HOLD_FIRST frames, then back up): no
        for _ in 0..HOLD_FIRST {
            p.watch(0.3, 1.0, false);
        }
        p.watch(0.42, 1.0, false);
        for _ in 0..HOLD_FIRST {
            p.watch(0.3, 1.0, false);
        }
        assert!(!p.on, "two dips are not a fraction that stays under");
        // under for as long as it likes where frames are gathered: a sharp
        // picture already, at every beat
        for _ in 0..200 {
            p.watch(0.2, 1.0, true);
        }
        assert!(!p.on);
        for _ in 0..HOLD_FIRST {
            p.watch(0.3, 1.0, false);
        }
        // under for longer: the floor, two beats to begin with
        p.watch(0.3, 1.0, false);
        assert!(p.on && p.k == 2, "k {}", p.k);
        let mut far = Paced::default();
        for _ in 0..=HOLD_FIRST {
            far.watch(0.2, 1.0, false);
        }
        assert!(far.on && far.k == 2);
        // its frames take 42 ms: three beats after a few of them, and they
        // stay three, at the floor (no room in three beats for more)
        for i in 0..20 {
            assert!(!far.frame(42.3, budget, 1.0));
            assert_eq!((far.k, far.up), (if i < 3 { 2 } else { 3 }, 0), "frame {i}");
        }
        // (one slow frame changes nothing, nor two apart)
        for ms in [70.0, 42.3, 42.3, 90.0, 42.3] {
            assert!(!far.frame(ms, budget, 1.0));
            assert_eq!(far.k, 3);
        }
        // slower for good: four; and quicker again: back to three
        for _ in 0..5 {
            far.frame(52.0, budget, 1.0);
        }
        assert_eq!(far.k, 4);
        for _ in 0..5 {
            far.frame(42.3, budget, 1.0);
        }
        assert_eq!((far.k, far.up), (3, 0));
        // the view moved, and the frame rate's fraction is under still: it
        // holds; moved to where the rate holds more: let go
        far.moved(0.25, 1.0);
        assert!(far.on && far.k == 3);
        far.moved(0.38, 1.0);
        assert!(!far.on);
        // the scene grown light: frames at the floor fit one beat with
        // room, and the floor says so (the fraction goes on from it)
        for _ in 0..3 {
            assert!(!p.frame(20.0, budget, 1.0));
        }
        let mut handed = false;
        for _ in 0..30 {
            handed |= p.frame(9.0, budget, 1.0);
        }
        assert!(handed && !p.on);
        // where the settings allow less than the floor, that is the floor
        assert_eq!((Paced::floor(1.0), Paced::floor(0.3)), (SELF_FLOOR, 0.3));
        let mut low = Paced::default();
        for _ in 0..200 {
            low.watch(0.27, 0.3, false);
        }
        assert!(!low.on, "0.27 of an allowed 0.3 is a little under");
        for _ in 0..=HOLD_FIRST {
            low.watch(0.2, 0.3, false);
        }
        assert!(low.on);
        // and the frame rate's fraction, handed the floor, goes on from it
        let mut m = Motion { scale: 0.2, ceiling: 0.25, hold: 100, ..Motion::default() };
        m.go_on_at(SELF_FLOOR, 1.0);
        assert!(m.scale <= SELF_FLOOR && m.scale > SELF_FLOOR / STEP && !m.ceiling.is_finite() && m.hold == 0);
    }

    /// Frames a little over the time allowed them (a twentieth; up to a
    /// tenth used to be let be) are late: the fraction comes down a step,
    /// its frames are in time there, and it stays.
    #[test]
    fn a_little_over_is_late() {
        let budget = 16.0 * SHARE;
        let mut m = Motion::default();
        run(&mut m, 40, 0.0, budget * 1.05, budget, 1.0);
        assert!(m.scale < 1.0 && m.scale > 0.9, "one step down: {}", m.scale);
        assert!(budget * 1.05 * m.scale * m.scale <= budget, "its frames are in time there");
        let at = m.scale;
        run(&mut m, 400, 0.0, budget * 1.05, budget, 1.0);
        assert_eq!(m.scale, at, "no room to spare there: it stays");
        // just within the time: let be
        let mut m = Motion::default();
        run(&mut m, 400, 0.0, budget * 0.97, budget, 1.0);
        assert_eq!(m.scale, 1.0);
    }

    /// The smallest fraction there is: a fifth each way in a small view,
    /// less in a large one, where a fifth is still many pixels (the one
    /// that makes 48,000, a tenth at the least). A scene too slow for any
    /// of them goes down to it and no further.
    #[test]
    fn a_large_view_goes_lower() {
        let budget = 16.0 * SHARE;
        let floor = |pixels: usize| {
            let mut m = Motion::default();
            m.first_fits(pixels, 1.0);
            m.floor()
        };
        assert_eq!(floor(914 * 658), MIN_SCALE);
        assert_eq!(floor(1280 * 720), MIN_SCALE);
        assert!((floor(1914 * 1258) - 0.1412).abs() < 1e-3, "{}", floor(1914 * 1258));
        assert_eq!(floor(3214 * 1958), MIN_SCALE_LARGE);
        // a scene of 4 s a frame whole: down to the floor of its view
        for (pixels, least) in [(914 * 658, MIN_SCALE), (3214 * 1958, MIN_SCALE_LARGE)] {
            let mut m = Motion::default();
            m.first_fits(pixels, 1.0);
            run(&mut m, 60, 0.0, 4000.0, budget, 1.0);
            assert!((m.scale - least).abs() < 1e-6, "{} in a view of {pixels}", m.scale);
        }
        // one that nearly holds the rate at a fifth (frames 1.3 times the
        // time allowed there) stays at a fifth in the large view too; one
        // that takes 2.5 times goes under it, to where its frames fit
        let at_fifth = |times: f32| {
            let mut m = Motion::default();
            m.first_fits(3214 * 1958, 1.0);
            let whole = budget * times / (MIN_SCALE * MIN_SCALE);
            run(&mut m, 200, 0.0, whole, budget, 1.0);
            (m.scale, whole * m.scale * m.scale / budget)
        };
        let (k, _) = at_fifth(1.3);
        assert!((k - MIN_SCALE).abs() < 1e-6, "{k}");
        // one a little late at a fifth (a twelfth over): a step under it,
        // where its frames fit, and it stays there
        let (k, share) = at_fifth(1.08);
        assert!((k - MIN_SCALE / STEP).abs() < 1e-6 && share <= 1.0, "{k}: frames {share} of the time");
        // (in a small view a fifth is the floor, whatever)
        let mut small = Motion::default();
        small.first_fits(914 * 658, 1.0);
        run(&mut small, 200, 0.0, budget * 1.08 / (MIN_SCALE * MIN_SCALE), budget, 1.0);
        assert!((small.scale - MIN_SCALE).abs() < 1e-6, "{}", small.scale);
        let (k, share) = at_fifth(2.5);
        assert!(k < MIN_SCALE && k > MIN_SCALE_LARGE && share <= 1.0, "{k}: frames {share} of the time");
        // under a fifth, then the scene gets lighter (1.7 times over at a
        // fifth, where it would stay had it come from above): up only as
        // far as its frames fit, not back to a fifth to run late there
        let mut m = Motion::default();
        m.first_fits(3214 * 1958, 1.0);
        let whole = |times: f32| budget * times / (MIN_SCALE * MIN_SCALE);
        run(&mut m, 200, 0.0, whole(2.5), budget, 1.0);
        let low = m.scale;
        run(&mut m, 400, 0.0, whole(1.7), budget, 1.0);
        let share = whole(1.7) * m.scale * m.scale / budget;
        assert!(m.scale > low && m.scale < MIN_SCALE && share <= 1.0, "{} from {low}: frames {share} of the time", m.scale);
        // lighter still (it fits at a fifth and more): above a fifth again
        run(&mut m, 400, 0.0, whole(0.5), budget, 1.0);
        assert!(m.scale > MIN_SCALE, "{}", m.scale);
        // one of 250 ms a frame at a fifth of a 4K view (6.2 s whole): a
        // quarter of that at a tenth
        let mut m = Motion::default();
        m.first_fits(3214 * 1958, 1.0);
        let whole = 250.0 / (MIN_SCALE * MIN_SCALE);
        run(&mut m, 60, 0.0, whole, budget, 1.0);
        assert!((whole * m.scale * m.scale - 62.5).abs() < 0.1, "{} ms a frame at {}", whole * m.scale * m.scale, m.scale);
    }

    /// The beat of a moving view's jobs: one a tick, on the beat while they
    /// keep up, and never ahead of the clock. Jobs that go out at once, a
    /// window frame apart for seconds (a screenshot waiting while the view
    /// moves), leave the next beat a tick away at most, not seconds.
    #[test]
    fn the_beat_does_not_run_ahead() {
        use std::time::{Duration, Instant};
        let (tick, t0) = (Duration::from_micros(16_667), Instant::now());
        let at = |us: u64| t0 + Duration::from_micros(us);
        // not before its beat; on it (the beat, not the moment asked); far behind: from now
        assert_eq!(beat(t0, at(6_000), tick, false), None);
        assert_eq!(beat(t0, at(16_400), tick, false), Some(t0 + tick), "half a millisecond early is on the beat");
        assert_eq!(beat(t0, at(20_000), tick, false), Some(t0 + tick));
        assert_eq!(beat(t0, at(40_000), tick, false), Some(at(40_000)));
        // at once: now, and the beat goes on from there
        assert_eq!(beat(t0, at(6_000), tick, true), Some(at(6_000)));
        // a window frame every 6 ms for four seconds, each job at once
        let mut last = t0;
        for frame in 1..=666u64 {
            let now = at(frame * 6_000);
            last = beat(last, now, tick, true).unwrap();
            assert!(last <= now, "frame {frame}: the beat is ahead of the clock");
        }
        // then the next moving job, not at once: within a tick
        let end = at(666 * 6_000);
        assert!((1..=4u64).any(|k| beat(last, end + Duration::from_micros(k * 6_000), tick, false).is_some()), "the next job goes within a tick");
        // jobs asked every frame of a 60 Hz window go out on every beat
        let mut last = t0;
        let mut out = 0;
        for frame in 1..=600u64 {
            if let Some(t) = beat(last, at(frame * 6_000), tick, false) {
                last = t;
                out += 1;
            }
        }
        assert!((205..=216).contains(&out), "{out} jobs in 3.6 s at 60 a second");
    }

    /// A scene nothing is known of: the first frame of a large view is
    /// drawn coarse (600,000 pixels at most), a small view's whole, and
    /// what the first frame takes says where to go on: whole for a scene
    /// that is quick, a fraction that fits for one that is slow. A still
    /// pass timed before the view first moves says it instead.
    #[test]
    fn a_scene_never_timed_starts_coarse() {
        let budget = 16.0 * SHARE;
        let (uhd, small) = (3214 * 1958, 914 * 725);
        // the first frame's fraction: by the view's pixels
        let first = |pixels: usize, most: f32| {
            let mut m = Motion::unknown();
            m.first_fits(pixels, most);
            m.scale
        };
        let k = first(uhd, 1.0);
        assert!(k > FIRST && k < 0.32 && uhd as f32 * k * k <= FIRST_PIXELS, "{k}");
        assert_eq!(first(small, 1.0), 1.0, "a small view is drawn whole");
        assert_eq!(first(600 * 400, 1.0), 1.0);
        assert!(first(1280 * 720, 1.0) < 0.9, "one of 920,000 pixels is not");
        assert!((first(20_000 * 10_000, 1.0) - FIRST).abs() < 1e-6, "no coarser than a sixteenth of the pixels");
        assert_eq!(first(small, 0.5), 0.5, "the settings' most is kept to");
        // a quick scene (8 ms whole) in the large view: one coarse frame, then whole
        let mut m = Motion::unknown();
        m.first_fits(uhd, 1.0);
        m.start(budget, 1.0);
        assert_eq!(m.scale, k, "no still pass timed: the first frame stays coarse");
        m.frame(8.0 * k * k, budget, 1.0);
        assert_eq!(m.scale, 1.0);
        // (and its size is not asked for again: frames have been timed)
        m.first_fits(uhd, 1.0);
        assert_eq!(m.scale, 1.0);
        // a slow one (700 ms whole): the smallest fraction, and one of 50 ms
        // the fraction that fits, with frames in time there
        let mut m = Motion::unknown();
        m.first_fits(uhd, 1.0);
        m.frame(700.0 * k * k, budget, 1.0);
        assert!(m.scale < MIN_SCALE && m.scale >= MIN_SCALE_LARGE && 700.0 * m.scale * m.scale <= budget, "{}", m.scale);
        let mut m = Motion::unknown();
        m.first_fits(uhd, 1.0);
        m.frame(50.0 * k * k, budget, 1.0);
        let fits = m.scale;
        assert!(fits > k && fits < 1.0 && 50.0 * fits * fits <= budget, "{fits}");
        // (and it stays there: its frames are in time)
        let after = run(&mut m, 40, 0.0, 50.0, budget, 1.0);
        assert!(after.iter().all(|k| *k == fits), "{after:?}");
        // a still pass timed first (the scene opened and left alone, then
        // moved): the fraction comes from that, as for any view
        let mut m = Motion::unknown();
        m.first_fits(uhd, 1.0);
        m.still(60.0);
        m.start(budget, 1.0);
        let from_still = m.scale;
        assert!(from_still > k && 60.0 * from_still * from_still <= budget, "{from_still}");
        m.first_fits(uhd, 1.0);
        assert_eq!(m.scale, from_still, "the view's size is not asked for any more");
        m.frame(60.0 * from_still * from_still, budget, 1.0);
        m.frame(60.0 * from_still * from_still, budget, 1.0);
        assert_eq!(m.scale, from_still, "its frames are counted as any moving frames, not as a first");
        // the first frame drawn whole (a screenshot was waiting for it):
        // it says as much, by its pixels
        let mut m = Motion::unknown();
        m.first_fits(uhd, 1.0);
        m.first_frame(50.0, 1.0, budget, 1.0);
        assert!(!m.first() && m.scale == fits, "{} for {fits}", m.scale);
        m.first_frame(5.0, 1.0, budget, 1.0);
        assert_eq!(m.scale, fits, "only the first frame is one");
    }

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
        // nor does a still view whose passes are unlike a moving frame
        // (path traced, moving in direct light), whatever they took
        m.still(4000.0);
        m.still_unlike(4000.0);
        m.start(budget, 1.0);
        assert_eq!(m.scale, was);
        // (but the first time a view moves, it is something to start from)
        let mut first = Motion::default();
        first.still_unlike(400.0);
        first.start(budget, 1.0);
        assert!(first.scale < 0.3, "{}", first.scale);
    }

    /// Frames that run late at one fraction though the pixels say they
    /// should not (every third one takes 25 ms more there): down, and not
    /// back up to it for two seconds' frames, then tried again.
    #[test]
    fn does_not_go_back_to_where_frames_ran_late() {
        let budget = 1000.0 / 60.0 * SHARE;
        let mut m = Motion::default();
        let top = STEP.powi(-1);
        let mut frame = 0;
        // 11 ms at the whole resolution; from `top` up, every third frame 25 ms more
        let mut run = |m: &mut Motion, frames: usize| -> Vec<f32> {
            (0..frames)
                .map(|_| {
                    frame += 1;
                    let spike = if m.scale >= top && frame % 3 == 0 { 25.0 } else { 0.0 };
                    m.frame(11.0 * m.scale * m.scale + spike, budget, 1.0);
                    m.scale
                })
                .collect()
        };
        // ten seconds of it: at the fraction below nearly all the time,
        // the late one tried a handful of times (after half a second, a
        // second, two, four), each try a few frames and straight back
        let scales = run(&mut m, 600);
        let below = step_under(top * 0.999, 1.0);
        let at = |s: f32| scales[60..].iter().filter(|&&x| x == s).count();
        let tries: Vec<usize> = (61..600).filter(|&i| scales[i - 1] < top && scales[i] >= top).collect();
        assert!(at(below) > 500, "{} of 540 frames at the fraction below; tries at {tries:?}", at(below));
        assert!((2..=5).contains(&tries.len()), "tries at {tries:?}");
        // (each try later after the last than the one before)
        assert!(tries.windows(3).all(|w| w[2] - w[1] > w[1] - w[0]), "tries at {tries:?}");
        assert!(scales[60..].iter().all(|&s| s >= below), "a try that fails goes back to where it came from, not lower");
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

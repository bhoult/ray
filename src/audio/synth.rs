//! The synthesizer and mixer. Things struck ring in the modes of what they
//! are made of (`family.rs`); splashes are a burst of noise and the bubbles
//! after it; steps, shots and pushes are short bursts; and the beds (wind,
//! sea, rain, night, fire, the rocket, things sliding and rolling) are
//! filtered noise whose loudness follows a state (`Beds`). All of it goes
//! through a small room and a limiter.
//!
//! `render` never allocates, locks or waits (it runs in the sound card's
//! callback), and is a function of the commands and the number of samples
//! alone: the same scene gives the same sound, sample for sample.

use super::family::Family;
use std::f32::consts::TAU;

/// The most things sounding at once: beyond it the faintest gives way.
pub const VOICES: usize = 48;
const PARTIALS: usize = 7;
/// Samples between two updates of what changes slowly.
const BLOCK: usize = 32;
/// The rate the numbers here were chosen at: what goes by the sample or by
/// the block is worked out from it for the device's own (`per_sample`,
/// `Voice::place`, `Synth::grain`), so a sound is the same at any.
const TUNED: f32 = 48_000.0;
/// Quieter than this is nothing (sums that small only slow the processor
/// down: denormals).
const NOTHING: f32 = 1e-12;
/// A voice quieter than this has ended.
const SILENCE: f32 = 2e-5;
/// A voice whose place is taken fades out over this long (seconds), beside
/// the others, as many at once as there are: a heap of things thrown into
/// the water takes the place of all of them in one frame (of sixteen, the
/// rest were cut off in the middle of a swing).
const GIVE_WAY: f32 = 0.005;
const GIVING_WAY: usize = VOICES;
/// Things sliding or rolling heard at once.
pub const RUBS: usize = 4;
/// Fires heard at once.
pub const FIRES: usize = 3;

/// Where a sound comes from, as heard: its loudness (1: near), its side (-1
/// left .. 1 right), and how far something stands between it and the ears
/// (0 nothing .. 1 a wall): that lets the low of it through, and less of it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Place {
    pub gain: f32,
    pub pan: f32,
    pub wall: f32,
}

/// What a wall between lets through: under how many Hz, and how much of that.
const WALL_HZ: f32 = 700.0;
const WALL_GAIN: f32 = 0.6;

/// The share a sample of a smoothing filter for a sound `wall` behind a wall
/// (1: it lets all of it through), and the loudness left.
fn muffle(wall: f32, rate: f32) -> (f32, f32) {
    let wall = if wall.is_finite() { wall.clamp(0.0, 1.0) } else { 0.0 };
    if wall < 0.01 {
        return (1.0, 1.0);
    }
    let hz = 14_000.0 * (WALL_HZ / 14_000.0).powf(wall);
    (1.0 - (-TAU * hz / rate).exp(), 1.0 - (1.0 - WALL_GAIN) * wall)
}

/// Something that happens once.
#[derive(Clone, Copy, Debug)]
pub enum Sound {
    /// a thing of `size` metres struck, `force` 0..1; `planted`: it is part
    /// of the ground or stands fast, and hardly rings
    Hit { family: Family, size: f32, force: f32, planted: bool },
    /// something `size` metres across through the water's surface at
    /// `speed` m/s
    Splash { size: f32, speed: f32 },
    /// a foot set down on `family`, `force` 0..1, by a walker `tall` times a
    /// person's height; `wet`: in shallow water
    Step { family: Family, force: f32, tall: f32, wet: bool },
    /// an arm's stroke in the water
    Stroke { force: f32 },
    /// pushing off, or something thrown: a rush of air
    Whoosh { force: f32 },
    /// the gravity gun, charged 0..1
    Shot { charge: f32 },
}

/// Something sliding (`slide`, 0..1) or rolling (`roll`) on something.
#[derive(Clone, Copy, Debug, Default)]
pub struct Rub {
    pub family: Option<Family>,
    pub slide: f32,
    pub roll: f32,
    pub size: f32,
    pub pan: f32,
    /// as a Place's
    pub wall: f32,
}

/// Rain, each 0..1: how hard it falls, how much of what is heard of it falls
/// on water and on metal, and how far a roof is between it and the ears (0
/// under the open sky, 1 indoors).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rain {
    pub fall: f32,
    pub water: f32,
    pub metal: f32,
    pub roof: f32,
}

/// What goes on for as long as it does: levels, 0..1.
#[derive(Clone, Copy, Debug, Default)]
pub struct Beds {
    /// everything's loudness (the preferences' volume), and the ambience's
    /// (wind, sea, rain, night, fire) against it
    pub volume: f32,
    pub ambience: f32,
    pub wind: f32,
    pub sea: f32,
    pub rain: Rain,
    pub night: f32,
    pub fires: [Place; FIRES],
    pub rocket: f32,
    /// a shot or a throw charging (0: none)
    pub charge: f32,
    pub rubs: [Rub; RUBS],
    /// the ears are under water: everything is dull and close
    pub under: bool,
    /// how closed in the place is (0 open air, 1 a room): its echo
    pub room: f32,
}

#[derive(Clone, Copy, Debug)]
pub enum Cmd {
    /// a sound from a place, so many seconds from now
    Play(Sound, Place, f32),
    Beds(Beds),
}

/// White noise and chance (xorshift).
#[derive(Clone, Copy)]
struct Rng(u32);

impl Rng {
    fn bits(&mut self) -> u32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        self.0
    }
    /// 0..1
    fn unit(&mut self) -> f32 {
        (self.bits() >> 8) as f32 * (1.0 / 16_777_216.0)
    }
    /// -1..1
    fn white(&mut self) -> f32 {
        self.unit() * 2.0 - 1.0
    }
    /// `a`..`b`
    fn within(&mut self, a: f32, b: f32) -> f32 {
        a + (b - a) * self.unit()
    }
}

/// A state-variable filter (trapezoidal: stable at any pitch below half the
/// rate): its low and its band output, the band's as loud at its peak
/// whatever `q`.
#[derive(Clone, Copy, Default)]
struct Filter {
    a: f32,
    b: f32,
    g: f32,
    k: f32,
}

impl Filter {
    fn tune(&mut self, hz: f32, q: f32, rate: f32) {
        self.g = (std::f32::consts::PI * (hz / rate).clamp(1e-4, 0.45)).tan();
        self.k = 1.0 / q.max(0.3);
    }
    /// (low, band)
    #[inline(always)]
    fn run(&mut self, x: f32) -> (f32, f32) {
        let (g, k) = (self.g, self.k);
        let d = 1.0 / (1.0 + g * (g + k));
        let v1 = d * (self.a + g * (x - self.b));
        let v2 = self.b + g * v1;
        self.a = 2.0 * v1 - self.a;
        self.b = 2.0 * v2 - self.b;
        (v2, v1 * k)
    }
}

/// One decaying mode: a point turning about the origin and falling in.
#[derive(Clone, Copy, Default)]
struct Partial {
    c: f32,
    s: f32,
    rc: f32,
    rs: f32,
    hz: f32,
    keep: f32,
}

impl Partial {
    fn new(hz: f32, amp: f32, t60: f32, rate: f32) -> Partial {
        let mut p = Partial { c: amp, s: 0.0, rc: 1.0, rs: 0.0, hz, keep: keep(t60, rate) };
        p.turn(rate);
        p
    }
    fn turn(&mut self, rate: f32) {
        (self.rs, self.rc) = (TAU * self.hz / rate).sin_cos();
    }
}

/// A smoothing filter's share a sample, given what it is at `TUNED`.
fn per_sample(share: f32, rate: f32) -> f32 {
    1.0 - (1.0 - share).powf(TUNED / rate)
}

/// `v`, or nothing where it is next to that.
#[inline(always)]
fn audible(v: f32) -> f32 {
    if v.abs() < NOTHING { 0.0 } else { v }
}

/// What a level is multiplied by a sample to fall 60 dB in `t60` seconds.
fn keep(t60: f32, rate: f32) -> f32 {
    (-6.9078 / (t60.max(1e-3) * rate)).exp()
}

/// A sound that ends by itself: some modes and a burst of noise.
#[derive(Clone, Copy)]
struct Voice {
    on: bool,
    /// samples until it begins
    wait: u32,
    partials: [Partial; PARTIALS],
    n: usize,
    /// the pitch's factor a block (bubbles rise)
    chirp: f32,
    noise: f32,
    noise_keep: f32,
    /// the noise's rise, 0..1, and what it gains a sample
    rise: f32,
    rise_by: f32,
    filter: Filter,
    noise_hz: f32,
    noise_q: f32,
    sweep: f32,
    left: f32,
    right: f32,
    /// the modes begin as the blow does, over the noise's rise
    pressed: bool,
    /// behind a wall: a smoothing filter's share a sample (1: none), twice
    soft: f32,
    low: [f32; 2],
    /// giving way: what is left of it, 0..1, and what that loses a sample
    fade: f32,
    fade_by: f32,
}

const QUIET: Voice = Voice {
    on: false,
    wait: 0,
    partials: [Partial { c: 0.0, s: 0.0, rc: 1.0, rs: 0.0, hz: 0.0, keep: 0.0 }; PARTIALS],
    n: 0,
    chirp: 1.0,
    noise: 0.0,
    noise_keep: 0.0,
    rise: 1.0,
    rise_by: 1.0,
    filter: Filter { a: 0.0, b: 0.0, g: 0.1, k: 1.0 },
    noise_hz: 1000.0,
    noise_q: 0.7,
    sweep: 1.0,
    left: 0.0,
    right: 0.0,
    pressed: false,
    soft: 1.0,
    low: [0.0; 2],
    fade: 1.0,
    fade_by: 0.0,
};

impl Voice {
    /// How loud it is now, about.
    fn level(&self) -> f32 {
        let ring: f32 = self.partials[..self.n].iter().map(|p| p.c.abs().max(p.s.abs())).sum();
        (ring + self.noise.abs() * 0.5) * self.left.max(self.right) * self.fade
    }

    fn place(mut self, p: Place, rate: f32, delay: f32) -> Voice {
        let a = (p.pan.clamp(-1.0, 1.0) * 0.85 + 1.0) * std::f32::consts::FRAC_PI_4;
        let (soft, through) = muffle(p.wall, rate);
        self.soft = soft;
        let g = p.gain.clamp(0.0, 1.5) * through * std::f32::consts::SQRT_2;
        (self.left, self.right) = (g * a.cos(), g * a.sin());
        self.wait = (delay.clamp(0.0, 2.0) * rate) as u32;
        // (its glides are by the block, and a block is shorter the higher the
        // rate: at 192 kHz the gravity gun's thump had fallen to a tenth of
        // its pitch in a tenth of a second, too low to be heard)
        self.chirp = self.chirp.powf(TUNED / rate);
        self.sweep = self.sweep.powf(TUNED / rate);
        self.on = true;
        self
    }

    fn noise(level: f32, hz: f32, q: f32, t60: f32, rise: f32, rate: f32) -> Voice {
        let mut v = Voice { noise: level, noise_hz: hz, noise_q: q, noise_keep: keep(t60, rate), rise: 0.0, rise_by: 1.0 / (rise * rate).max(1.0), ..QUIET };
        v.filter.tune(hz, q, rate);
        v
    }

    fn mode(&mut self, hz: f32, amp: f32, t60: f32, rate: f32) {
        if self.n < PARTIALS && hz > 15.0 && hz < rate * 0.42 {
            self.partials[self.n] = Partial::new(hz, amp, t60, rate);
            self.n += 1;
        }
    }
}

/// A value that follows its target smoothly, a block at a time.
#[derive(Clone, Copy, Default)]
struct Ease(f32);

impl Ease {
    fn to(&mut self, target: f32, k: f32) -> f32 {
        let was = self.0;
        self.0 += (target - was) * k;
        // (there, not for ever a little short of it: near 1 the last of the
        // way is too small a step to change it)
        if self.0 == was || (target - self.0).abs() < 1e-7 {
            self.0 = target;
        }
        self.0
    }
}

/// A fire going on: its loudness, side and the wall before it, which it goes
/// to smoothly (taken as they came, a step at every frame of the window, and
/// a jump where two fires changed places).
#[derive(Clone, Copy, Default)]
struct Bed {
    gain: Ease,
    pan: Ease,
    wall: Ease,
    filter: Filter,
    low: [f32; 2],
}

/// Something sliding or rolling: the same, and what it is: that stays as it
/// was while it fades (it became a pebble of stone, and every slide ended in
/// a hiss).
#[derive(Clone, Copy, Default)]
struct Rubbed {
    slide: Ease,
    roll: Ease,
    pan: Ease,
    wall: Ease,
    is: Rub,
    hiss: Filter,
    rumble: Filter,
    low: [f32; 2],
}

/// Drops of the rain heard one by one at once.
const DRIPS: usize = 40;

/// The rain going on: a hiss of all the far drops, the rush of a downpour,
/// the roof it drums on, and the near drops each by itself.
#[derive(Clone, Copy)]
struct Shower {
    fall: Ease,
    water: Ease,
    metal: Ease,
    roof: Ease,
    hiss: [Filter; 2],
    rush: [Filter; 2],
    drum: [Filter; 2],
    low: [[f32; 2]; 2],
    /// a mode each, and how loud it is left and right
    drips: [(Partial, f32, f32); DRIPS],
    next: usize,
}

const DRY: Shower = Shower {
    fall: Ease(0.0),
    water: Ease(0.0),
    metal: Ease(0.0),
    roof: Ease(0.0),
    hiss: [Filter { a: 0.0, b: 0.0, g: 0.1, k: 1.0 }; 2],
    rush: [Filter { a: 0.0, b: 0.0, g: 0.1, k: 1.0 }; 2],
    drum: [Filter { a: 0.0, b: 0.0, g: 0.1, k: 1.0 }; 2],
    low: [[0.0; 2]; 2],
    drips: [(Partial { c: 0.0, s: 0.0, rc: 1.0, rs: 0.0, hz: 0.0, keep: 0.0 }, 0.0, 0.0); DRIPS],
    next: 0,
};

impl Shower {
    /// Another drop strikes, `loud` at most: on metal it rings, on water it
    /// leaves a bubble that does (Minnaert's pitch: millimetres across), on
    /// anything else it ticks.
    fn drip(&mut self, rng: &mut Rng, loud: f32, rate: f32) {
        let on = rng.unit();
        let (hz, t60, amp) = if on < self.metal.0 * 0.8 {
            (rng.within(900.0, 5200.0), rng.within(0.05, 0.22), 0.8)
        } else if on < self.metal.0 * 0.8 + self.water.0 * 0.7 {
            (rng.within(1500.0, 5600.0), rng.within(0.02, 0.06), 0.9)
        } else {
            (rng.within(1600.0, 7000.0), rng.within(0.003, 0.010), 1.3)
        };
        // (most are faint: near ones are few)
        let near = rng.unit();
        let amp = amp * loud * (0.08 + near * near * near);
        let pan = (rng.white() * 0.85 + 1.0) * std::f32::consts::FRAC_PI_4;
        if hz < rate * 0.42 {
            self.drips[self.next] = (Partial::new(hz, amp, t60, rate), pan.cos(), pan.sin());
            self.next = (self.next + 1) % DRIPS;
        }
    }
}

struct Cricket {
    hz: f32,
    phase: f32,
    /// seconds into its chirp, and how long until the next
    t: f32,
    every: f32,
    left: f32,
    right: f32,
}

/// The echo of a room: four delay lines feeding one another.
struct Room {
    lines: [Vec<f32>; 4],
    at: [usize; 4],
    dull: [f32; 4],
    /// how much of the way to a wave its walls let through a sample
    soft: f32,
}

impl Room {
    fn new(rate: f32) -> Room {
        Room { lines: [0.0297, 0.0371, 0.0411, 0.0533].map(|s| vec![0.0; (s * rate) as usize]), at: [0; 4], dull: [0.0; 4], soft: per_sample(0.45, rate) }
    }

    #[inline(always)]
    fn run(&mut self, l: f32, r: f32, feed: f32) -> (f32, f32) {
        for i in 0..4 {
            let out = self.lines[i][self.at[i]];
            self.dull[i] = audible(self.dull[i] + (out - self.dull[i]) * self.soft);
        }
        let x = self.dull;
        let half = (x[0] + x[1] + x[2] + x[3]) * 0.5;
        let input = [l, r, r, l];
        for i in 0..4 {
            let v = input[i] + (x[i] - half) * feed;
            self.lines[i][self.at[i]] = audible(v);
            self.at[i] += 1;
            if self.at[i] == self.lines[i].len() {
                self.at[i] = 0;
            }
        }
        (x[0] + x[2], x[1] + x[3])
    }
}

/// The loudest it gets.
const CEILING: f32 = 0.8;

/// What moves is taken to have stopped when nothing is heard of it for this
/// long (seconds).
const UNTOLD: f64 = 0.5;

pub struct Synth {
    rate: f32,
    /// how loud the noise is made: white noise is spread over half the rate,
    /// so what a filter lets through of it is fainter the higher that is
    /// (3 dB for twice the rate, against the tones)
    grain: f32,
    voices: [Voice; VOICES],
    /// voices whose place was taken, fading
    leaving: [Voice; GIVING_WAY],
    rng: Rng,
    /// what the beds are to be, and what they are
    want: Beds,
    /// when that was last said
    told: f64,
    volume: Ease,
    ambience: Ease,
    wind: Ease,
    sea: Ease,
    night: Ease,
    rocket: Ease,
    charge: Ease,
    room_wet: Ease,
    open: Ease,
    fires: [Bed; FIRES],
    rubs: [Rubbed; RUBS],
    wind_filter: [Filter; 4],
    sea_filter: [Filter; 4],
    shower: Shower,
    rocket_filter: [Filter; 2],
    /// slow wanderings: the gusts
    gust: [f32; 3],
    gust_to: [f32; 3],
    /// the hum's two tones', and its shiver's
    charge_phase: [f32; 3],
    crickets: [Cricket; 4],
    room: Room,
    /// the ears' filter (under water)
    ear: [f32; 4],
    /// a block made and not yet let out: the limiter sees what is coming.
    /// Its loudness at most, and what everything is turned down to
    held: [[f32; 2]; BLOCK],
    held_peak: f32,
    down: f32,
    /// a block let out, and how much of it is taken
    out: [[f32; 2]; BLOCK],
    taken: usize,
    /// seconds since it began
    t: f64,
}

impl Synth {
    pub fn new(rate: u32) -> Synth {
        let rate = (rate as f32).clamp(8000.0, 384_000.0);
        let cricket = |hz, every, pan: f32| Cricket { hz, phase: 0.0, t: 0.0, every, left: 1.0 - pan, right: pan };
        Synth {
            rate,
            grain: (rate / TUNED).sqrt(),
            voices: [QUIET; VOICES],
            leaving: [QUIET; GIVING_WAY],
            rng: Rng(0x9E37_79B9),
            want: Beds::default(),
            told: 0.0,
            volume: Ease::default(),
            ambience: Ease::default(),
            wind: Ease::default(),
            sea: Ease::default(),
            night: Ease::default(),
            rocket: Ease::default(),
            charge: Ease::default(),
            room_wet: Ease::default(),
            open: Ease(1.0),
            fires: [Bed::default(); FIRES],
            rubs: [Rubbed::default(); RUBS],
            wind_filter: [Filter::default(); 4],
            sea_filter: [Filter::default(); 4],
            shower: DRY,
            rocket_filter: [Filter::default(); 2],
            gust: [0.5; 3],
            gust_to: [0.5; 3],
            charge_phase: [0.0; 3],
            crickets: [cricket(4150.0, 0.62, 0.2), cricket(4620.0, 0.81, 0.75), cricket(3780.0, 1.13, 0.5), cricket(5050.0, 1.47, 0.95)],
            room: Room::new(rate),
            ear: [0.0; 4],
            held: [[0.0; 2]; BLOCK],
            held_peak: 0.0,
            down: 1.0,
            out: [[0.0; 2]; BLOCK],
            taken: BLOCK,
            t: 0.0,
        }
    }

    /// The voices sounding now, or about to.
    #[cfg(test)]
    pub fn sounding(&self) -> usize {
        self.voices.iter().filter(|v| v.on).count()
    }

    pub fn command(&mut self, c: Cmd) {
        match c {
            Cmd::Beds(b) => (self.want, self.told) = (b, self.t),
            Cmd::Play(s, p, delay) => {
                if p.gain > 1e-4 && p.gain.is_finite() && p.pan.is_finite() && delay.is_finite() {
                    self.play(s, p, delay);
                }
            }
        }
    }

    /// Puts a voice where there is room, or in the faintest's place when it
    /// is louder than that.
    fn add(&mut self, v: Voice) {
        let free = self.voices.iter().position(|v| !v.on).or_else(|| {
            let (i, least) = self.voices.iter().map(Voice::level).enumerate().min_by(|a, b| a.1.total_cmp(&b.1))?;
            (least < v.level()).then_some(i)
        });
        if let Some(i) = free {
            let old = std::mem::replace(&mut self.voices[i], v);
            // (cut off in the middle of a swing, it clicked)
            if old.on && old.wait == 0 {
                let least = |l: &Voice| if l.on { l.level() } else { -1.0 };
                if let Some(l) = self.leaving.iter_mut().min_by(|a, b| least(a).total_cmp(&least(b))) {
                    *l = Voice { fade_by: 1.0 / (GIVE_WAY * self.rate), ..old };
                }
            }
        }
    }

    fn play(&mut self, s: Sound, p: Place, delay: f32) {
        let rate = self.rate;
        let whole = |v: f32| if v.is_finite() { v } else { 0.0 };
        match s {
            Sound::Hit { family, size, force, planted } => {
                let v = self.struck(family, whole(size), whole(force).clamp(0.0, 1.0), planted);
                self.add(v.place(p, rate, delay));
            }
            Sound::Splash { size, speed } => {
                let (size, speed) = (whole(size).clamp(0.02, 8.0), whole(speed).clamp(0.0, 60.0));
                let force = ((speed / 8.0).sqrt() * (size / 0.6).powf(0.4)).clamp(0.02, 1.0);
                // the slap, and the spray falling back after it
                let mut slap = Voice::noise(0.9 * force, 900.0 / size.powf(0.35), 0.6, 0.12 + 0.25 * size.min(2.0).sqrt(), 0.004, rate);
                slap.sweep = 0.995;
                self.add(slap.place(p, rate, delay));
                let spray = Voice::noise(0.35 * force * force.sqrt(), 3800.0, 0.5, 0.35 + 0.5 * force, 0.06, rate);
                self.add(spray.place(p, rate, delay + 0.03));
                // the bubbles it drags under: each rings at the pitch of its
                // radius (Minnaert: 3.26 / r), rising as it nears the surface
                let n = 2 + (force * 7.0) as usize;
                for _ in 0..n {
                    let r = 0.0035 + 0.02 * size.min(1.5) * self.rng.unit().powi(2);
                    let mut v = QUIET;
                    let t60 = 0.05 + 6.0 * r;
                    let amp = 0.28 * force * self.rng.within(0.4, 1.0);
                    v.mode(3.26 / r, amp, t60, rate);
                    v.chirp = 1.0 + self.rng.within(0.001, 0.006);
                    let late = delay + 0.04 + 0.35 * force.sqrt() * self.rng.unit();
                    let pan = p.pan + self.rng.white() * 0.15;
                    self.add(v.place(Place { pan, ..p }, rate, late));
                }
            }
            Sound::Step { family, force, tall, wet } => {
                let (force, tall) = (whole(force).clamp(0.0, 1.0), whole(tall).clamp(0.3, 4.0));
                // the heel, then the ball of the foot
                let r = family.ring();
                let vary = self.rng.within(0.92, 1.09);
                let deep = 1.0 / tall.powf(0.7);
                for (k, late) in [(1.0, 0.0), (0.55, 0.075 * tall.sqrt())] {
                    let (hz, q, len) = match family {
                        Family::Soft => (900.0, 0.5, 0.10),
                        _ => (r.noise_pitch.min(2200.0) * 0.55, 0.8, 0.045),
                    };
                    let mut v = Voice::noise(0.85 * force * k, hz * vary * deep, q, len * tall.sqrt(), if family == Family::Soft { 0.012 } else { 0.002 }, rate);
                    v.mode(82.0 * vary * deep, 0.45 * force * k, 0.06, rate);
                    match family {
                        Family::Wood => v.mode(210.0 * vary * deep, 0.22 * force * k, 0.09, rate),
                        Family::Metal => {
                            v.mode(430.0 * vary * deep, 0.10 * force * k, 0.35, rate);
                            v.mode(1187.0 * vary * deep, 0.05 * force * k, 0.22, rate);
                        }
                        Family::Glass | Family::Ceramic => v.mode(1350.0 * vary * deep, 0.05 * force * k, 0.07, rate),
                        _ => {}
                    }
                    self.add(v.place(p, rate, delay + late));
                }
                if wet {
                    self.play(Sound::Splash { size: 0.2 * tall, speed: 1.0 + 2.0 * force }, Place { gain: p.gain * 0.6, ..p }, delay);
                }
            }
            Sound::Stroke { force } => {
                let force = whole(force).clamp(0.0, 1.0);
                let mut v = Voice::noise(0.45 * force, 520.0 * self.rng.within(0.85, 1.2), 0.7, 0.75, 0.16, rate);
                v.sweep = 1.0008;
                self.add(v.place(p, rate, delay));
                self.play(Sound::Splash { size: 0.12, speed: 1.2 * force }, Place { gain: p.gain * 0.5, ..p }, delay + 0.12);
            }
            Sound::Whoosh { force } => {
                let force = whole(force).clamp(0.0, 1.0);
                let mut v = Voice::noise(0.35 * force, 420.0 + 900.0 * force, 0.9, 0.28 + 0.2 * force, 0.05, rate);
                v.sweep = 0.9985;
                self.add(v.place(p, rate, delay));
            }
            Sound::Shot { charge } => {
                let c = whole(charge).clamp(0.0, 1.0);
                let force = 0.35 + 0.65 * c;
                // a falling thump, and the air after it
                let mut v = Voice::noise(0.5 * force, 1700.0, 0.6, 0.16 + 0.2 * c, 0.002, rate);
                v.sweep = 0.993;
                v.mode(150.0 + 60.0 * c, 0.7 * force, 0.28 + 0.25 * c, rate);
                v.mode(301.0 + 120.0 * c, 0.25 * force, 0.18, rate);
                v.chirp = 0.996;
                self.add(v.place(p, rate, delay));
            }
        }
    }

    /// The voice of something struck.
    fn struck(&mut self, family: Family, size: f32, force: f32, planted: bool) -> Voice {
        let rate = self.rate;
        let r = family.ring();
        let size = size.clamp(0.01, 12.0);
        // smaller things ring higher, and shorter
        let pitch = (r.pitch * size.powf(-0.8)).clamp(28.0, 5200.0) * self.rng.within(0.97, 1.03);
        let mut t60 = r.decay * size.clamp(0.05, 4.0).powf(0.35);
        if planted {
            t60 *= 0.35;
        }
        // a blow lasts a moment, shorter the harder the surface and the
        // blow: modes quicker than that moment are hardly struck
        let top = 300.0 + (r.hard * r.hard) * 9000.0 * (0.25 + 0.75 * force.sqrt());
        let blow = 0.12 + 0.88 * force;
        let mut v = Voice::noise(r.noise * 0.55 * blow * force.sqrt(), (r.noise_pitch * size.powf(-0.3)).clamp(80.0, 7000.0), 0.7, 0.02 + 0.03 * size.min(2.0), 0.0006 + 0.003 * (1.0 - r.hard), rate);
        v.pressed = true;
        let mut sum = 0.0;
        let mut amps = [0.0f32; PARTIALS];
        for (a, m) in amps.iter_mut().zip(r.modes) {
            // (where it was struck decides how much of each mode there is)
            let x = pitch * m / top;
            *a = self.rng.within(0.45, 1.0) / (1.0 + x * x) / m.powf(0.35);
            sum += *a;
        }
        let k = 0.75 * force.powf(0.85) / sum.max(1e-3) * if planted { 0.6 } else { 1.0 };
        for (a, m) in amps.iter().zip(r.modes) {
            let faster = 1.0 + r.damping * (m - 1.0) + (pitch * m / 6000.0).powi(2);
            v.mode(pitch * m, a * k, t60 / faster, rate);
        }
        v
    }

    /// The next samples, left and right in turn, between -1 and 1.
    /// (However many are asked for at a time.)
    pub fn render(&mut self, out: &mut [f32]) {
        for o in out.chunks_exact_mut(2) {
            if self.taken == BLOCK {
                self.block();
                self.taken = 0;
            }
            o.copy_from_slice(&self.out[self.taken]);
            self.taken += 1;
        }
    }

    fn block(&mut self) {
        let rate = self.rate;
        let n = BLOCK;
        let dt = n as f32 / rate;
        self.t += dt as f64;
        let mut w = self.want;
        // (a window that has stopped drawing says nothing more: the place goes
        // on, but what somebody or something was doing in it does not)
        if self.t - self.told > UNTOLD {
            (w.rocket, w.charge, w.rubs) = (0.0, 0.0, Default::default());
        }
        let ok = |v: f32| if v.is_finite() { v.clamp(0.0, 1.0) } else { 0.0 };
        // (how much of the way to its target each goes in a block)
        let ease = |tau: f32| 1.0 - (-dt / tau).exp();
        let (slow, quick) = (ease(0.7), ease(0.06));
        let volume0 = self.volume.0;
        let volume1 = self.volume.to(ok(w.volume), ease(0.04));
        let ambience = self.ambience.to(ok(w.ambience), ease(0.35));
        let wind = self.wind.to(ok(w.wind), slow) * ambience;
        let sea = self.sea.to(ok(w.sea), slow) * ambience;
        let night = self.night.to(ok(w.night), slow) * ambience;
        let rocket = self.rocket.to(ok(w.rocket), quick);
        let charge = self.charge.to(ok(w.charge), quick);
        let wet = self.room_wet.to(ok(w.room), slow);
        let open = self.open.to(if w.under { per_sample(0.045, rate) } else { 1.0 }, ease(0.08));
        let grain = self.grain;
        let mut mix = [[0.0f32; 2]; BLOCK];

        for v in self.voices.iter_mut().chain(&mut self.leaving).filter(|v| v.on) {
            if v.wait as usize >= n {
                v.wait -= n as u32;
                continue;
            }
            let from = std::mem::take(&mut v.wait) as usize;
            for m in &mut mix[from..] {
                let mut x = 0.0;
                for p in &mut v.partials[..v.n] {
                    (p.c, p.s) = ((p.c * p.rc - p.s * p.rs) * p.keep, (p.c * p.rs + p.s * p.rc) * p.keep);
                    x += p.s;
                }
                if v.pressed {
                    // (a blow presses for a moment before it is over: begun
                    // at full swing, rubber and earth ticked)
                    // (soon, though: over all of that, the soft ones lost
                    // 2 dB of what they are)
                    let k = (3.0 * v.rise).min(1.0);
                    x *= k * k * (3.0 - 2.0 * k);
                }
                v.rise = (v.rise + v.rise_by).min(1.0);
                if v.noise > SILENCE {
                    if v.rise >= 1.0 {
                        v.noise *= v.noise_keep;
                    }
                    x += v.filter.run(self.rng.white() * grain).1 * v.noise * v.rise * 1.6;
                }
                if v.soft < 1.0 {
                    v.low[0] += (x - v.low[0]) * v.soft;
                    v.low[1] += (v.low[0] - v.low[1]) * v.soft;
                    x = v.low[1];
                }
                x *= v.fade;
                v.fade = (v.fade - v.fade_by).max(0.0);
                m[0] += x * v.left;
                m[1] += x * v.right;
            }
            if v.chirp != 1.0 {
                for p in &mut v.partials[..v.n] {
                    p.hz = (p.hz * v.chirp).min(rate * 0.42);
                    p.turn(rate);
                }
            }
            if v.sweep != 1.0 {
                v.noise_hz = (v.noise_hz * v.sweep).clamp(60.0, rate * 0.4);
                v.filter.tune(v.noise_hz, v.noise_q, rate);
            }
            if v.level() < SILENCE {
                v.on = false;
            }
        }

        // ---- the gusts wander toward a new strength now and then
        for i in 0..3 {
            if self.rng.unit() < dt * [0.5, 0.9, 0.35][i] {
                self.gust_to[i] = self.rng.unit();
            }
            self.gust[i] += (self.gust_to[i] - self.gust[i]) * ease([1.4, 0.8, 2.5][i]);
        }
        if wind > 1e-4 {
            let g = self.gust;
            // a low rush, and the whistle of the stronger gusts
            for side in 0..2 {
                self.wind_filter[side].tune(140.0 + 420.0 * g[0] * (0.4 + wind) + 40.0 * side as f32, 0.5, rate);
                self.wind_filter[2 + side].tune(480.0 + 700.0 * g[1] + 90.0 * side as f32, 3.5, rate);
            }
            let (low, whistle) = (wind * (0.40 + 1.28 * g[0]), wind * wind * 0.40 * g[1] * g[0]);
            for m in mix.iter_mut() {
                for side in 0..2 {
                    let x = self.rng.white() * grain;
                    m[side] += self.wind_filter[side].run(x).0 * low + self.wind_filter[2 + side].run(x).1 * whistle;
                }
            }
        }
        if sea > 1e-4 {
            // waves of three lengths, each heard as it swells and breaks,
            // slowly from side to side
            let t = self.t;
            let swell = |period: f64, at: f64| {
                let x = ((t / period + at).fract()) as f32;
                // (up over two thirds of it, gone in the rest)
                let up = if x < 0.62 { x / 0.62 } else { (1.0 - x) / 0.38 };
                up * up * (3.0 - 2.0 * up)
            };
            let (a, b, c) = (swell(7.3, 0.1), swell(9.7, 0.45), swell(12.9, 0.8));
            let body = [0.25 + 0.5 * a + 0.35 * c, 0.25 + 0.5 * b + 0.35 * c];
            let hiss = [a * a * 0.8 + c * 0.2, b * b * 0.8 + c * 0.2];
            for side in 0..2 {
                self.sea_filter[side].tune(230.0 + 330.0 * body[side], 0.5, rate);
                self.sea_filter[2 + side].tune(2100.0 + 1500.0 * hiss[side], 0.45, rate);
            }
            for m in mix.iter_mut() {
                for side in 0..2 {
                    let x = self.rng.white() * grain;
                    m[side] += self.sea_filter[side].run(x).0 * sea * 1.05 * body[side] + self.sea_filter[2 + side].run(x).1 * sea * 0.22 * hiss[side];
                }
            }
        }
        let sh = &mut self.shower;
        let rain = sh.fall.to(ok(w.rain.fall), slow) * ambience;
        if rain > 1e-4 {
            sh.water.to(ok(w.rain.water), slow);
            sh.metal.to(ok(w.rain.metal), slow);
            // (from under the sky to under a roof in a step or two)
            let roof = sh.roof.to(ok(w.rain.roof), ease(0.25));
            let g = self.gust;
            let through = muffle(roof, rate).1;
            // (the air and the ground take the top off it even in the open:
            // a hiss up to 20 kHz is an untuned radio's)
            let soft = 1.0 - (-TAU * 6500.0 * (WALL_HZ / 6500.0).powf(roof) / rate).exp();
            for side in 0..2 {
                // (harder rain has bigger drops: lower)
                sh.hiss[side].tune(3800.0 - 1300.0 * rain + 400.0 * g[1] + 160.0 * side as f32, 0.5, rate);
                sh.rush[side].tune(620.0 + 260.0 * g[0] + 50.0 * side as f32, 0.5, rate);
                sh.drum[side].tune(190.0 + 60.0 * g[2], 0.7, rate);
            }
            let wide = 1.0 + 0.6 * sh.water.0;
            let hiss = 0.24 * wide * rain.powf(0.8) * (0.85 + 0.3 * g[1]);
            let rush = 0.34 * wide * rain * rain.sqrt() * (0.8 + 0.4 * g[0]);
            let drum = 0.24 * rain * roof;
            // the near drops: some tens a second in a drizzle, hundreds in a downpour
            let mut due = (30.0 + 420.0 * rain) * dt;
            while self.rng.unit() < due {
                sh.drip(&mut self.rng, 0.45 * (0.5 + 0.5 * rain), rate);
                due -= 1.0;
            }
            for m in mix.iter_mut() {
                let mut x = [0.0f32; 2];
                for (p, l, r) in sh.drips.iter_mut().filter(|d| d.0.keep > 0.0) {
                    (p.c, p.s) = ((p.c * p.rc - p.s * p.rs) * p.keep, (p.c * p.rs + p.s * p.rc) * p.keep);
                    x[0] += p.s * *l * rain.sqrt();
                    x[1] += p.s * *r * rain.sqrt();
                }
                for side in 0..2 {
                    let white = self.rng.white() * grain;
                    let far = x[side] + sh.hiss[side].run(white).1 * hiss + sh.rush[side].run(white).0 * rush;
                    let low = &mut sh.low[side];
                    low[0] = audible(low[0] + (far - low[0]) * soft);
                    low[1] = audible(low[1] + (low[0] - low[1]) * soft);
                    m[side] += low[1] * through + sh.drum[side].run(white).1 * drum;
                }
            }
            for d in sh.drips.iter_mut().filter(|d| d.0.c.abs().max(d.0.s.abs()) < SILENCE) {
                d.0.keep = 0.0;
            }
        }
        if night > 1e-4 {
            for c in &mut self.crickets {
                c.t += dt;
                if c.t > c.every {
                    c.t = 0.0;
                    c.every = self.rng.within(0.55, 1.6);
                }
                // three pulses of 16 ms, 38 ms apart
                let pulse = |t: f32| if t < 0.114 { ((t % 0.038) / 0.022).min(1.0) } else { 1.0 };
                let (e0, e1) = ((std::f32::consts::PI * pulse(c.t - dt.min(c.t))).sin().max(0.0), (std::f32::consts::PI * pulse(c.t)).sin().max(0.0));
                if e0 > 1e-3 || e1 > 1e-3 {
                    let step = TAU * c.hz / rate;
                    for (i, m) in mix.iter_mut().enumerate() {
                        c.phase = (c.phase + step) % TAU;
                        let x = c.phase.sin() * (e0 + (e1 - e0) * i as f32 / n as f32) * night * 0.035;
                        m[0] += x * c.left;
                        m[1] += x * c.right;
                    }
                }
            }
        }
        let side = |v: f32| if v.is_finite() { v.clamp(-1.0, 1.0) } else { 0.0 };
        for i in 0..FIRES {
            let f = w.fires[i];
            let bed = &mut self.fires[i];
            let faint = bed.gain.0 < 1e-4;
            let g = bed.gain.to(ok(f.gain), ease(0.25)) * ambience;
            if f.gain > 0.0 {
                let k = if faint { 1.0 } else { quick };
                bed.pan.to(side(f.pan), k);
                bed.wall.to(ok(f.wall), k);
            }
            if g < 1e-4 {
                continue;
            }
            let (pan, wall) = (bed.pan.0, bed.wall.0);
            let (soft, through) = muffle(wall, rate);
            let (l, r) = (g * through * (1.0 - 0.6 * pan), g * through * (1.0 + 0.6 * pan));
            // the draught, and the wood's cracks: now and then, in flurries
            bed.filter.tune(210.0 + 160.0 * self.gust[1], 0.5, rate);
            for m in mix.iter_mut() {
                let mut x = bed.filter.run(self.rng.white() * grain).0 * 0.5;
                bed.low[0] += (x - bed.low[0]) * soft;
                x = bed.low[0];
                m[0] += x * l;
                m[1] += x * r;
            }
            if self.rng.unit() < dt * (3.0 + 20.0 * self.gust[2] * self.gust[2]) {
                let loud = self.rng.unit().powi(3) * 0.5 + 0.05;
                let v = Voice::noise(loud, self.rng.within(1100.0, 5200.0), 1.4, self.rng.within(0.006, 0.035), 0.0004, rate);
                self.add(v.place(Place { gain: g, pan, wall }, rate, 0.0));
            }
        }
        if rocket > 1e-4 {
            self.rocket_filter[0].tune(90.0 + 380.0 * rocket, 0.8, rate);
            self.rocket_filter[1].tune(500.0 + 1500.0 * rocket, 0.6, rate);
            for m in mix.iter_mut() {
                let x = self.rng.white() * grain;
                let y = self.rocket_filter[0].run(x).0 * 0.75 * rocket.sqrt() + self.rocket_filter[1].run(x).1 * 0.18 * rocket;
                m[0] += y;
                m[1] += y;
            }
        }
        if charge > 1e-3 {
            // a hum rising a fifth and a bit over an octave, with its fifth
            let hz = 85.0 * (1.0 + 2.2 * charge);
            let g = 0.10 * charge.sqrt();
            // (its phase is added up: worked out from the time, the rate
            // changing with the charge, it shivered faster the longer the
            // program had run)
            self.charge_phase[2] = (self.charge_phase[2] + (6.0 + 9.0 * charge) * dt) % 1.0;
            let shiver = 1.0 - 0.35 * charge * (0.5 + 0.5 * (self.charge_phase[2] * TAU).sin());
            for m in mix.iter_mut() {
                self.charge_phase[0] = (self.charge_phase[0] + hz / rate) % 1.0;
                self.charge_phase[1] = (self.charge_phase[1] + hz * 1.503 / rate) % 1.0;
                let tone = |p: f32| (p * TAU).sin() + 0.35 * (p * 2.0 * TAU).sin() + 0.15 * (p * 3.0 * TAU).sin();
                let x = (tone(self.charge_phase[0]) + 0.5 * tone(self.charge_phase[1])) * g * shiver;
                m[0] += x;
                m[1] += x;
            }
        }
        for (r, on) in w.rubs.iter().zip(&mut self.rubs) {
            let faint = on.slide.0.max(on.roll.0) < 1e-4;
            let (slide, roll) = (on.slide.to(ok(r.slide), quick), on.roll.to(ok(r.roll), quick));
            if r.family.is_some() {
                on.is = *r;
                let k = if faint { 1.0 } else { quick };
                on.pan.to(side(r.pan), k);
                on.wall.to(ok(r.wall), k);
            }
            if slide < 1e-4 && roll < 1e-4 {
                continue;
            }
            let ring = on.is.family.unwrap_or(Family::Stone).ring();
            let size = if on.is.size.is_finite() { on.is.size.clamp(0.05, 6.0) } else { 1.0 };
            on.hiss.tune((ring.noise_pitch * 0.55 * size.powf(-0.3)).clamp(150.0, 5000.0) * (0.7 + 0.5 * slide), 0.8, rate);
            on.rumble.tune((160.0 * size.powf(-0.4)).clamp(60.0, 700.0) * (0.7 + 0.6 * roll), 0.9, rate);
            let (soft, through) = muffle(on.wall.0, rate);
            let (l, r) = (through * (1.0 - 0.6 * on.pan.0), through * (1.0 + 0.6 * on.pan.0));
            for m in mix.iter_mut() {
                let x = self.rng.white() * grain;
                let mut y = on.hiss.run(x).1 * slide * 0.28 + on.rumble.run(x).0 * roll * 0.5;
                on.low[0] += (y - on.low[0]) * soft;
                on.low[1] += (on.low[0] - on.low[1]) * soft;
                y = on.low[1];
                m[0] += y * l;
                m[1] += y * r;
            }
        }

        // ---- the ears, the room, the volume and the limiter
        let mut most = 0.0f32;
        for (i, m) in mix.iter_mut().enumerate() {
            let mut x = *m;
            if open < 0.995 {
                for side in 0..2 {
                    self.ear[side] = audible(self.ear[side] + (x[side] - self.ear[side]) * open);
                    self.ear[2 + side] = audible(self.ear[2 + side] + (self.ear[side] - self.ear[2 + side]) * open);
                }
                x = [self.ear[2], self.ear[3]];
            }
            let (l, r) = self.room.run(x[0] * wet * 0.35, x[1] * wet * 0.35, 0.55 + 0.33 * wet);
            let volume = volume0 + (volume1 - volume0) * (i + 1) as f32 / n as f32;
            x = [(x[0] + l) * volume, (x[1] + r) * volume];
            *m = x.map(|v| if v.is_finite() { v } else { 0.0 });
            most = most.max(m[0].abs()).max(m[1].abs());
        }
        // (turned down before a peak comes, on the way through the block
        // before it, to where that just fits, and back up slowly after:
        // turned down as it came, a loud blow's first swing was cut off flat)
        let fits = CEILING / most.max(self.held_peak).max(CEILING);
        let (from, back) = (self.down, self.down + (1.0 - self.down) * ease(1.0 / 6.0));
        self.down = if back > 1.0 - 1e-6 { fits } else { back.min(fits) };
        for (i, (o, x)) in self.out.iter_mut().zip(&self.held).enumerate() {
            let k = from + (self.down - from) * (i + 1) as f32 / n as f32;
            *o = x.map(|v| (v * k).clamp(-1.0, 1.0));
        }
        (self.held, self.held_peak) = (mix, most);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 48_000;
    const NEAR: Place = Place { gain: 1.0, pan: 0.0, wall: 0.0 };

    fn loud() -> Synth {
        let mut s = Synth::new(RATE);
        s.command(Cmd::Beds(Beds { volume: 1.0, ambience: 1.0, ..Default::default() }));
        run(&mut s, 0.5);
        s
    }

    fn run(s: &mut Synth, secs: f32) -> Vec<f32> {
        let mut out = vec![0.0; (secs * RATE as f32) as usize * 2];
        s.render(&mut out);
        out
    }

    fn rms(x: &[f32]) -> f32 {
        (x.iter().map(|v| v * v).sum::<f32>() / x.len().max(1) as f32).sqrt()
    }

    fn every_sound() -> Vec<Sound> {
        let mut all = Vec::new();
        for family in Family::ALL {
            for size in [0.0, 0.05, 0.6, 3.0, f32::INFINITY] {
                all.push(Sound::Hit { family, size, force: 1.0, planted: size > 1.0 });
            }
            all.push(Sound::Step { family, force: 1.0, tall: 1.0, wet: family == Family::Soft });
        }
        all.extend([Sound::Splash { size: 2.0, speed: 20.0 }, Sound::Splash { size: f32::NAN, speed: f32::NAN }, Sound::Stroke { force: 1.0 }, Sound::Whoosh { force: 1.0 }, Sound::Shot { charge: 1.0 }]);
        all
    }

    /// The pitch with the most power among some (Goertzel).
    fn power(x: &[f32], hz: f32) -> f32 {
        let (mut c, mut s) = (0.0f64, 0.0f64);
        for (i, v) in x.iter().step_by(2).enumerate() {
            let a = std::f64::consts::TAU * hz as f64 * i as f64 / RATE as f64;
            c += *v as f64 * a.cos();
            s += *v as f64 * a.sin();
        }
        ((c * c + s * s).sqrt() / x.len() as f64) as f32
    }

    /// The share of the sound's changes from sample to sample: bright sounds
    /// have more (the mean frequency, about, Hz).
    fn brightness(x: &[f32]) -> f32 {
        let l: Vec<f32> = x.iter().step_by(2).copied().collect();
        let d: Vec<f32> = l.windows(2).map(|w| w[1] - w[0]).collect();
        rms(&d) / rms(&l).max(1e-9) * RATE as f32 / TAU
    }

    /// Every sound is heard, bounded, and over within a few seconds: then
    /// there is no voice left and nothing but zeros' worth.
    #[test]
    fn sounds_are_bounded_and_end() {
        for snd in every_sound() {
            let mut s = loud();
            s.command(Cmd::Play(snd, NEAR, 0.0));
            let out = run(&mut s, 0.5);
            assert!(out.iter().all(|v| v.is_finite() && v.abs() <= 1.0), "{snd:?}");
            assert!(out.iter().any(|v| v.abs() > 1e-3), "{snd:?} is not heard");
            run(&mut s, 7.0);
            assert_eq!(s.sounding(), 0, "{snd:?} goes on");
            assert!(rms(&run(&mut s, 0.1)) < 1e-5, "{snd:?} leaves something");
        }
    }

    /// Everything at once, with nonsense among it: bounded, no NaN, no more
    /// voices than there are, and silent again after.
    #[test]
    fn a_pile_of_sound_stays_within_bounds() {
        let mut s = loud();
        let nan = Place { gain: f32::NAN, pan: f32::NAN, wall: f32::NAN };
        s.command(Cmd::Beds(Beds { volume: 1.0, ambience: 1.0, wind: 1.0, sea: 1.0, rain: Rain { fall: 1.0, water: f32::NAN, metal: 1.0, roof: f32::NAN }, night: 1.0, fires: [NEAR, nan, NEAR], rocket: 1.0, charge: 1.0, rubs: [Rub { family: Some(Family::Metal), slide: 1.0, roll: f32::NAN, size: f32::NAN, pan: 9.0, wall: f32::NAN }; RUBS], under: false, room: 1.0 }));
        for k in 0..20 {
            for snd in every_sound() {
                s.command(Cmd::Play(snd, if k == 3 { nan } else { NEAR }, 0.0));
            }
            let out = run(&mut s, 0.05);
            assert!(out.iter().all(|v| v.is_finite() && v.abs() <= 1.0));
            assert!(s.sounding() <= VOICES);
        }
        s.command(Cmd::Beds(Beds { volume: 1.0, ..Default::default() }));
        run(&mut s, 14.0);
        assert!(rms(&run(&mut s, 0.2)) < 1e-4);
    }

    /// The same commands give the same samples, however they are cut into
    /// blocks of the synthesizer's own.
    #[test]
    fn the_same_every_time() {
        let play = |cut: usize| {
            let mut s = loud();
            s.command(Cmd::Beds(Beds { volume: 0.8, ambience: 0.6, wind: 0.5, sea: 0.5, night: 1.0, ..Default::default() }));
            for snd in every_sound() {
                s.command(Cmd::Play(snd, NEAR, 0.01));
            }
            let mut out = vec![0.0; 9600 * 2];
            for c in out.chunks_mut(2 * cut) {
                s.render(c);
            }
            out
        };
        assert_eq!(play(BLOCK), play(441));
        assert_eq!(play(BLOCK), play(7));
    }

    /// Things sound as they are: metal rings on where rubber has stopped,
    /// a small one higher than a big one, a harder blow louder and
    /// brighter; what stands to the left is louder there.
    #[test]
    fn materials_sound_apart() {
        let hit = |family, size, force, pan| {
            let mut s = loud();
            s.command(Cmd::Play(Sound::Hit { family, size, force, planted: false }, Place { gain: 1.0, pan, wall: 0.0 }, 0.0));
            run(&mut s, 1.0)
        };
        let late = |x: &[f32]| rms(&x[x.len() / 2..]) / rms(&x[..x.len() / 10]);
        let (metal, glass, wood, rubber) = (hit(Family::Metal, 0.5, 0.6, 0.0), hit(Family::Glass, 0.5, 0.6, 0.0), hit(Family::Wood, 0.5, 0.6, 0.0), hit(Family::Rubber, 0.5, 0.6, 0.0));
        assert!(late(&metal) > 0.015 && late(&wood) < 1e-3 && late(&rubber) < 1e-3, "{} {} {}", late(&metal), late(&wood), late(&rubber));
        assert!(brightness(&glass) > brightness(&wood) && brightness(&wood) > brightness(&rubber), "{} {} {}", brightness(&glass), brightness(&wood), brightness(&rubber));
        assert!(brightness(&hit(Family::Glass, 0.1, 0.6, 0.0)) > brightness(&hit(Family::Glass, 1.5, 0.6, 0.0)));
        assert!(rms(&hit(Family::Stone, 0.5, 1.0, 0.0)) > 3.0 * rms(&hit(Family::Stone, 0.5, 0.1, 0.0)));
        // (its lowest mode is where the family's pitch puts it)
        let f = Family::Metal.ring().pitch * 0.5f32.powf(-0.8);
        let best = (0..200).map(|k| f * (0.9 + 0.001 * k as f32)).max_by(|a, b| power(&metal, *a).total_cmp(&power(&metal, *b))).unwrap();
        assert!((best / f - 1.0).abs() < 0.035, "{best} for {f}");
        let left = hit(Family::Wood, 0.5, 0.6, -1.0);
        let side = |k: usize| rms(&left.iter().skip(k).step_by(2).copied().collect::<Vec<_>>());
        assert!(side(0) > 3.0 * side(1));
    }

    /// With the volume down there is nothing at all, and under water what
    /// is heard is dull.
    #[test]
    fn volume_and_water() {
        let mut s = loud();
        s.command(Cmd::Beds(Beds { volume: 0.0, ambience: 1.0, wind: 1.0, sea: 1.0, ..Default::default() }));
        run(&mut s, 1.0);
        assert!(run(&mut s, 0.5).iter().all(|v| v.abs() < 1e-4));
        let sea = |under| {
            let mut s = loud();
            s.command(Cmd::Beds(Beds { volume: 1.0, ambience: 1.0, sea: 1.0, under, ..Default::default() }));
            run(&mut s, 3.0);
            brightness(&run(&mut s, 3.0))
        };
        assert!(sea(true) < 0.6 * sea(false), "{} {}", sea(true), sea(false));
    }

    /// Rain is as loud as it is hard, and brighter in a drizzle than in a
    /// downpour; under a roof it is duller and fainter, and still there; on
    /// water and on metal it is louder; and it stops: then there is nothing,
    /// and what else is heard is as if it had never rained.
    #[test]
    fn rain_sounds_as_hard_as_it_falls() {
        let after = |rain: Rain| {
            let mut s = loud();
            s.command(Cmd::Beds(Beds { volume: 0.5, ambience: 1.0, rain, ..Default::default() }));
            run(&mut s, 4.0);
            s
        };
        let of = |rain: Rain| {
            let x = run(&mut after(rain), 4.0);
            assert!(x.iter().all(|v| v.is_finite() && v.abs() <= CEILING), "{rain:?}");
            (rms(&x), brightness(&x))
        };
        let open = Rain { fall: 0.6, ..Default::default() };
        let (light, some, hard) = (of(Rain { fall: 0.15, ..open }), of(open), of(Rain { fall: 1.0, ..open }));
        assert!(light.0 > 2e-3 && some.0 > 1.6 * light.0 && hard.0 > 1.3 * some.0, "{light:?} {some:?} {hard:?}");
        assert!(light.1 > 1.05 * hard.1, "{light:?} {hard:?}");
        let (roof, water, metal) = (of(Rain { roof: 1.0, ..open }), of(Rain { water: 1.0, ..open }), of(Rain { metal: 1.0, ..open }));
        assert!(roof.1 < 0.5 * some.1 && roof.0 < 0.9 * some.0 && roof.0 > 0.1 * some.0, "{roof:?} {some:?}");
        assert!(water.0 > 1.05 * some.0 && metal.0 > 1.05 * some.0, "{some:?} {water:?} {metal:?}");
        // (whatever it is told)
        of(Rain { fall: f32::NAN, water: f32::INFINITY, metal: -3.0, roof: f32::NAN });
        let mut s = after(open);
        s.command(Cmd::Beds(Beds { volume: 0.5, ambience: 1.0, ..Default::default() }));
        run(&mut s, 12.0);
        assert!(run(&mut s, 0.5).iter().all(|v| *v == 0.0), "it goes on dripping");
    }

    /// `x` (left and right in turn, `rate` samples a second) in windows of 50
    /// ms: how loud each is, and how bright (its mean frequency, about, Hz),
    /// of what is under 5 kHz alone (every rate here has that).
    fn heard_as(x: &[f32], rate: u32) -> Vec<(f32, f32)> {
        let (mut lows, mut out) = ([Filter::default(); 2], Vec::new());
        for f in &mut lows {
            f.tune(5000.0, 0.7, rate as f32);
        }
        for w in x.chunks_exact(rate as usize / 20 * 2) {
            let l: Vec<f32> = w.iter().step_by(2).map(|v| lows.iter_mut().fold(*v, |v, f| f.run(v).0)).collect();
            let d: Vec<f32> = l.windows(2).map(|w| w[1] - w[0]).collect();
            out.push((rms(&l), rms(&d) / rms(&l).max(1e-9) * rate as f32 / TAU));
        }
        out
    }

    /// A sound is the same on a device of any rate, as loud and as high all
    /// along: at 192 kHz the gravity gun's thump fell out of hearing in a
    /// tenth of a second, and wind, splashes and steps were 6 dB fainter
    /// against what rings.
    #[test]
    fn the_same_at_any_rate() {
        let play = |rate: u32, beds: Beds, sound: Option<Sound>, secs: f32| {
            let mut s = Synth::new(rate);
            let mut x = vec![0.0; ((1.0 + secs) * 20.0).round() as usize * (rate as usize / 20) * 2];
            for (k, part) in x.chunks_mut(rate as usize / 20 * 2).enumerate() {
                // (told again and again, as the window does)
                s.command(Cmd::Beds(Beds { volume: 0.5, ambience: 1.0, ..beds }));
                if let Some(snd) = sound.filter(|_| k == 20) {
                    s.command(Cmd::Play(snd, NEAR, 0.0));
                }
                s.render(part);
            }
            heard_as(&x, rate).split_off(20)
        };
        let still = Beds::default();
        // (what a sound is, over how long, and how far any 50 ms of it may be
        // off in dB, 0: only the whole; noise is never twice the same)
        let sounds = [
            ("shot", still, Some(Sound::Shot { charge: 1.0 }), 0.25, 1.6),
            ("whoosh", still, Some(Sound::Whoosh { force: 1.0 }), 0.2, 5.0),
            ("stroke", still, Some(Sound::Stroke { force: 1.0 }), 0.4, 5.0),
            ("rocket", Beds { rocket: 1.0, ..still }, None, 3.0, 0.0),
            ("under water", Beds { sea: 1.0, under: true, ..still }, None, 6.0, 0.0),
            ("sea", Beds { sea: 1.0, ..still }, None, 6.0, 0.0),
            ("rain", Beds { rain: Rain { fall: 0.7, water: 0.5, metal: 0.0, roof: 0.0 }, ..still }, None, 6.0, 0.0),
            ("rain on a roof", Beds { rain: Rain { fall: 0.7, water: 0.0, metal: 0.0, roof: 1.0 }, ..still }, None, 6.0, 0.0),
            ("slide", Beds { rubs: [Rub { family: Some(Family::Wood), slide: 1.0, roll: 0.5, size: 0.5, pan: 0.0, wall: 0.0 }; RUBS], ..still }, None, 2.0, 0.0),
        ];
        for (name, beds, sound, secs, each) in sounds {
            let want = play(TUNED as u32, beds, sound, secs);
            for rate in [16_000, 44_100, 96_000, 192_000] {
                let got = play(rate, beds, sound, secs);
                let db = |a: f32, b: f32| 20.0 * (a / b.max(1e-9)).max(1e-9).log10();
                let all = |v: &[(f32, f32)]| ((v.iter().map(|w| w.0 * w.0).sum::<f32>() / v.len() as f32).sqrt(), v.iter().map(|w| w.0 * w.1).sum::<f32>() / v.iter().map(|w| w.0).sum::<f32>());
                let ((l0, p0), (l1, p1)) = (all(&want), all(&got));
                // (at 16 kHz the spray and the hiss above 6 kHz are cut off)
                let least = if rate < 40_000 { 1.6 } else { 1.2 };
                assert!(db(l1, l0).abs() < least, "{name} at {rate} Hz: {:.1} dB off", db(l1, l0));
                assert!((p1 / p0 - 1.0).abs() < 0.15, "{name} at {rate} Hz: at {p1:.0} Hz, not {p0:.0}");
                if each > 0.0 {
                    for (k, (a, b)) in want.iter().zip(&got).enumerate() {
                        assert!(db(b.0, a.0).abs() < each, "{name} at {rate} Hz: {:.1} dB off after {} ms", db(b.0, a.0), k * 50);
                    }
                }
            }
        }
        // (the shot's thump by its pitch, a tenth of a second in: noiseless)
        let pitch = |rate: u32| {
            let mut v = QUIET;
            v.mode(210.0, 0.5, 0.5, rate as f32);
            v.chirp = 0.996;
            let mut s = Synth::new(rate);
            s.add(v.place(NEAR, rate as f32, 0.0));
            s.render(&mut vec![0.0; rate as usize / 10 * 2]);
            s.voices[0].partials[0].hz
        };
        for rate in [16_000, 44_100, 96_000, 192_000] {
            assert!((pitch(rate) / pitch(48_000) - 1.0).abs() < 0.02, "at {rate} Hz the thump is at {} Hz, not {}", pitch(rate), pitch(48_000));
        }
    }

    /// Once a room has gone quiet nothing is left in it but nothing: sums
    /// too small to be heard were worked out for good, ten times as slowly.
    #[test]
    fn a_quiet_room_is_empty() {
        let mut s = loud();
        s.command(Cmd::Beds(Beds { volume: 1.0, ambience: 1.0, room: 1.0, under: true, ..Default::default() }));
        run(&mut s, 0.5);
        s.command(Cmd::Play(Sound::Shot { charge: 1.0 }, NEAR, 0.0));
        s.command(Cmd::Play(Sound::Splash { size: 1.0, speed: 9.0 }, NEAR, 0.0));
        run(&mut s, 30.0);
        let small = |v: f32| v != 0.0 && v.abs() < 1e-20;
        assert!(!s.room.dull.iter().chain(&s.ear).chain(s.room.lines.iter().flatten()).any(|v| small(*v)), "{:?} {:?}", s.room.dull, s.ear);
        assert!(s.room.dull.iter().chain(&s.ear).all(|v| *v == 0.0), "{:?} {:?}", s.room.dull, s.ear);
        assert_eq!((s.volume.0, s.ambience.0, s.room_wet.0), (1.0, 1.0, 1.0));
    }

    /// A gun charged sounds the same an hour into the program as at its
    /// start.
    #[test]
    fn a_charge_sounds_the_same_later() {
        let hum = |t: f64| {
            let mut s = loud();
            s.t = t;
            let mut out = Vec::new();
            for k in 0..100 {
                s.command(Cmd::Beds(Beds { volume: 1.0, charge: k as f32 / 100.0, ..Default::default() }));
                out.extend(run(&mut s, 0.01));
            }
            out
        };
        assert_eq!(hum(0.0), hum(3600.0));
    }

    /// A loud blow is turned down whole: its swings are as they would be at
    /// half the volume, not cut off flat, and nothing goes over the ceiling.
    #[test]
    fn a_loud_blow_is_not_cut_off_flat() {
        let play = |volume: f32| {
            let mut s = Synth::new(RATE);
            s.command(Cmd::Beds(Beds { volume, ..Default::default() }));
            run(&mut s, 1.0);
            for _ in 0..4 {
                s.command(Cmd::Play(Sound::Hit { family: Family::Metal, size: 1.0, force: 1.0, planted: false }, NEAR, 0.0));
            }
            run(&mut s, 0.4)
        };
        let (loud, soft) = (play(1.0), play(0.1));
        let top = |x: &[f32]| x.iter().fold(0.0f32, |a, v| a.max(v.abs()));
        assert!(top(&soft) * 10.0 > 1.2, "not loud enough to be turned down: {}", top(&soft) * 10.0);
        assert!(top(&loud) <= CEILING + 1e-3 && top(&loud) > 0.7, "{}", top(&loud));
        let flat = loud.chunks(2).collect::<Vec<_>>().windows(3).filter(|w| w.iter().all(|s| s[0].abs() > CEILING - 1e-3)).count();
        assert_eq!(flat, 0, "{flat} samples held at the ceiling");
        // (the same wave, but for how loud it is)
        let worst = loud.iter().zip(&soft).filter(|(_, b)| b.abs() > 0.01).map(|(a, b)| a / (b * 10.0)).fold((f32::MAX, 0.0f32), |(lo, hi), k| (lo.min(k), hi.max(k)));
        assert!(worst.0 > 0.15 && worst.1 < 1.01, "{worst:?}");
    }

    /// What slides sounds the same while it dies away, only fainter: every
    /// slide ended in the hiss of a pebble.
    #[test]
    fn a_slide_ends_as_it_was() {
        let mut s = loud();
        let on = |r: Rub| Cmd::Beds(Beds { volume: 1.0, rubs: [r, Rub::default(), Rub::default(), Rub::default()], ..Default::default() });
        s.command(on(Rub { family: Some(Family::Soft), slide: 0.8, roll: 0.0, size: 2.0, pan: 0.5, wall: 0.0 }));
        run(&mut s, 0.3);
        let during = run(&mut s, 0.1);
        s.command(on(Rub::default()));
        let after = run(&mut s, 0.1);
        assert!(rms(&after) < 0.8 * rms(&during) && brightness(&after) < 1.3 * brightness(&during), "{} then {} Hz", brightness(&during), brightness(&after));
        // (and stays to the right)
        let side = |x: &[f32], k: usize| rms(&x.iter().skip(k).step_by(2).copied().collect::<Vec<_>>());
        assert!(side(&after, 1) > 1.5 * side(&after, 0));
    }

    /// What the sound card's callback costs at its worst (every voice in
    /// use, every bed on), of the time its buffer lasts:
    /// cargo test --release what_a_callback_costs -- --ignored --nocapture
    #[test]
    #[ignore = "a measurement"]
    fn what_a_callback_costs() {
        let all = Beds { volume: 1.0, ambience: 1.0, wind: 1.0, sea: 1.0, rain: Rain { fall: 1.0, water: 0.5, metal: 0.5, roof: 0.5 }, night: 1.0, fires: [NEAR; FIRES], rocket: 1.0, charge: 1.0, under: false, room: 1.0, rubs: [Rub { family: Some(Family::Metal), slide: 1.0, roll: 1.0, size: 0.5, pan: 0.2, wall: 0.5 }; RUBS] };
        for (frames, busy) in [(256, true), (512, true), (1024, true), (512, false)] {
            let mut s = Synth::new(RATE);
            let mut out = vec![0.0; frames * 2];
            let mut took = Vec::new();
            for k in 0..2000 {
                s.command(Cmd::Beds(if busy { all } else { Beds::default() }));
                if busy && k % 8 == 0 {
                    for i in 0..VOICES {
                        s.command(Cmd::Play(Sound::Hit { family: Family::Metal, size: 0.3 + 0.01 * i as f32, force: 1.0, planted: false }, Place { wall: 0.5, ..NEAR }, 0.0));
                    }
                }
                let t = std::time::Instant::now();
                s.render(&mut out);
                took.push(t.elapsed().as_secs_f64() * 1e3);
            }
            took.sort_by(f64::total_cmp);
            let lasts = frames as f64 / 48.0;
            eprintln!("{frames} frames ({lasts:.1} ms), {}: median {:.3} ms, 99% {:.3}, worst {:.3}", if busy { "everything at once" } else { "silence" }, took[1000], took[1980], took[1999]);
        }
    }

    /// Behind a wall a sound is fainter and duller, whatever it is; half
    /// behind it, half so.
    #[test]
    fn a_wall_muffles() {
        let hit = |wall: f32| {
            let mut s = loud();
            s.command(Cmd::Play(Sound::Hit { family: Family::Glass, size: 0.5, force: 0.8, planted: false }, Place { wall, ..NEAR }, 0.0));
            run(&mut s, 0.5)
        };
        let slide = |wall: f32| {
            let mut s = loud();
            for _ in 0..5 {
                s.command(Cmd::Beds(Beds { volume: 1.0, ambience: 1.0, rubs: [Rub { family: Some(Family::Metal), slide: 1.0, roll: 0.0, size: 0.5, pan: 0.0, wall }; RUBS], ..Default::default() }));
                run(&mut s, 0.1);
            }
            run(&mut s, 0.4)
        };
        for (what, f) in [("a blow", &hit as &dyn Fn(f32) -> Vec<f32>), ("a slide", &slide)] {
            let (clear, half, behind) = (f(0.0), f(0.5), f(1.0));
            assert!(rms(&behind) < 0.4 * rms(&clear) && rms(&half) < rms(&clear) && rms(&half) > rms(&behind), "{what}: {} {} {}", rms(&clear), rms(&half), rms(&behind));
            assert!(brightness(&behind) < 0.6 * brightness(&clear) && rms(&behind) > 1e-4, "{what}: {} then {} Hz", brightness(&clear), brightness(&behind));
        }
    }

    /// Rubber does not tick: of a blow on it, next to nothing is far above
    /// what it rings at.
    #[test]
    fn soft_blows_do_not_tick() {
        for (family, size) in [(Family::Rubber, 0.5), (Family::Rubber, 1.5)] {
            let mut s = loud();
            s.command(Cmd::Play(Sound::Hit { family, size, force: 1.0, planted: false }, NEAR, 0.0));
            let x: Vec<f32> = run(&mut s, 0.02).iter().step_by(2).copied().collect();
            // (from one sample to the next it moves no more than a swing at
            // its pitch does)
            let (top, step) = (x.iter().fold(0.0f32, |a, v| a.max(v.abs())), x.windows(3).map(|w| (w[2] - 2.0 * w[1] + w[0]).abs()).fold(0.0f32, f32::max));
            assert!(step < 0.05 * top, "{family:?} {size}: bends by {:.3} of its height in a sample", step / top);
        }
    }

    /// A quarter of an hour of everything: as loud and as high at its end as
    /// at its start, and nothing builds up.
    #[test]
    fn a_long_run_stays_as_it_was() {
        let mut s = loud();
        let mut parts = Vec::new();
        for k in 0..900 {
            s.command(Cmd::Beds(Beds { volume: 0.5, ambience: 1.0, wind: 0.5, sea: 0.5, rain: Rain { fall: 0.5, water: 0.3, metal: 0.1, roof: 0.3 }, night: 0.5, fires: [NEAR; FIRES], room: 1.0, ..Default::default() }));
            s.command(Cmd::Play(every_sound()[k % every_sound().len()], NEAR, 0.0));
            // (all of the first and the last two minutes, and none of the
            // rest looked at)
            let x = run(&mut s, 1.0);
            if !(120..780).contains(&k) {
                parts.push((rms(&x), brightness(&x), x.iter().sum::<f32>() / x.len() as f32));
            }
        }
        let mean = |v: &[(f32, f32, f32)]| (v.iter().map(|p| p.0).sum::<f32>() / 120.0, v.iter().map(|p| p.1).sum::<f32>() / 120.0, v.iter().map(|p| p.2).sum::<f32>() / 120.0);
        let (a, b) = (mean(&parts[..120]), mean(&parts[120..]));
        assert!((b.0 / a.0 - 1.0).abs() < 0.1 && (b.1 / a.1 - 1.0).abs() < 0.1 && b.2.abs() < 1e-3, "{a:?} then {b:?}");
    }

    /// A voice that gives way to a louder one falls over a few
    /// milliseconds: no jump, and then it is gone.
    #[test]
    fn a_voice_gives_way_without_a_click() {
        // (low tones: from one sample to the next they hardly move)
        let tone = |amp: f32| {
            let mut v = QUIET;
            v.mode(100.0, amp, 20.0, RATE as f32);
            v.place(NEAR, RATE as f32, 0.0)
        };
        let mut s = loud();
        run(&mut s, 0.3);
        for _ in 0..VOICES {
            s.add(tone(0.01));
        }
        // to where they are all at the top of their swing
        let before = run(&mut s, 0.0025);
        let last = before[before.len() - 2];
        assert!(last.abs() > 0.2, "{last}");
        // (all of them at once: more than sixteen were cut off)
        for _ in 0..VOICES {
            s.add(tone(0.02));
        }
        assert_eq!(s.sounding(), VOICES);
        let after = run(&mut s, 0.02);
        let left: Vec<f32> = std::iter::once(last).chain(after.iter().step_by(2).copied()).collect();
        let jump = left.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f32::max);
        assert!(jump < 0.03, "{jump}");
        assert!(s.leaving.iter().all(|v| !v.on));
    }
}

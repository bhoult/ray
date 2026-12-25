//! Game mode: a walker in the scene, seen through its eyes. WASD walks (Shift
//! runs), Space jumps, the right mouse button fires a rocket pack on its back
//! (it builds up while held; it leans with the look: looking down tilts the
//! push forward), R and F
//! grow and shrink it with its feet where they are, the mouse looks. In
//! water it walks the bottom as deep as it goes; with nothing under it, it
//! floats (eyes above the surface, riding the waves) and swims; Space kicks
//! up, Space looking down dives, and under water it swims where it looks
//! until it comes up; swimming into a ledge climbs out. The middle button
//! makes what the crosshair is on the floor: the walker's down turns to it,
//! smoothly, as it falls there (it walks in a frame of its own, turned from
//! the world's: the probe turns what it asks about into the world).
//! Its body is three spheres stacked into a
//! capsule, pushed out of whatever it overlaps by the scene's distance: the
//! scene as the frame draws it (render::view_query: fractals at the frame's
//! detail, anchored at the camera), so it can walk into a sponge's tunnels a
//! micrometre wide. Speed, gravity and thrust scale with its height, so a
//! fall or a hop takes as long at any size; positions are f64, since a body
//! deep in a fractal is micrometres tall.

use crate::render::trace::dist_query_at;
use crate::render::{Ctx, vm::Regs};
use crate::simd::{F8, M8, V8};
use std::time::Instant;

type D3 = [f64; 3];
/// A rotation, rows: the walker's frame (its x, up and z) into the world.
pub type M3 = [D3; 3];

/// The eye's height and the body spheres' radius, as fractions of its height.
pub const EYE: f64 = 0.92;
pub const RADIUS: f64 = 0.2;
/// A person's height (m): speeds, gravity and thrust are a person's per this.
pub const HUMAN: f64 = 1.8;
/// Heights it can take (m): an anchored sponge's finest holes are 0.4 nm
/// (20 levels), so 10 nm still sees them.
pub const MIN_HEIGHT: f64 = 1e-8;
pub const MAX_HEIGHT: f64 = 1e4;
/// Walking and running (m/s for a person).
const WALK: f64 = 2.5;
/// With nothing asked of it, the walker comes to rest: once its eye has
/// stayed within `REST_BALL` of its height of one place for `REST_SECS`,
/// it is held where it is until something is asked of it or the world
/// changes (`stir`). Standing was never quite still: its speed across the
/// ground only halved toward nothing (the eye crept on for 2.6 s after the
/// keys were let go), and on a fractal, whose distance is an estimate, it
/// is pushed out of the ground by a different breadth at every step: a ten-
/// millionth of its height on a Menger sponge, two thousandths back and
/// forth on a quaternion Julia set, eight thousandths in a kalibox. And a
/// view that moves at all is drawn as a moving one, coarse, for as long as
/// that goes on: for good. (A hundredth of its height in 0.3 s is 6 cm/s
/// for a person: what drifts slower than that, with no key held, stops.)
const REST_BALL: f64 = 1e-2;
const REST_SECS: f64 = 0.3;
const RUN: f64 = 6.5;
/// Earth's gravity (m/s²): the rocket's push and a jump are a person's on
/// Earth, so where the scene's gravity is weaker they go further.
const G: f64 = crate::scene::EARTH_GRAVITY as f64;
/// The rocket pack's push at full power (in Earth g) and the fastest it
/// climbs (m/s for a person); how far it leans with the look at most
/// (radians: past that it would tip over); how much the air holds it back
/// across (per second), and what WASD adds there (m/s² for a person).
const THRUST: f64 = 2.0;
/// Seconds the rocket takes to build from nothing to full power while held,
/// and to die away once let go.
const SPOOL_UP: f64 = 2.0;
const SPOOL_DOWN: f64 = 0.6;
const CLIMB: f64 = 8.0;
pub const LEAN: f64 = 40.0 * std::f64::consts::PI / 180.0;
const DRAG: f64 = 0.6;
const AIR: f64 = 4.0;
/// A jump's push (m/s for a person: a metre high on Earth), and with a
/// direction held, the push that way on top of walking (running) speed.
const JUMP: f64 = 4.43;
const LEAP: f64 = 2.0;
/// The fastest it falls (m/s for a person).
const FALL: f64 = 60.0;
/// In water: the share of the body under the surface when it floats (its
/// buoyancy then equals its weight: a person floats chest deep, the eyes
/// out), how fast the water stops it rising and sinking and moving across
/// (per second, at that depth), swimming speed and how quickly it gets there
/// (m/s and per second, for a person), a kick up (Space), how fast it
/// scrambles up what it swims into (m/s for a person), and how high, of its
/// height above where it began.
const FLOAT: f64 = 0.75;
const WATER_DRAG: f64 = 4.0;
const WATER_DRAG_ACROSS: f64 = 1.5;
const SWIM: f64 = 1.3;
const SWIM_RUN: f64 = 2.2;
const SWIM_GRIP: f64 = 2.5;
const KICK: f64 = 3.0;
/// A dive: Space while swimming at the surface looking further down than
/// this (radians); and under water by more than PLUNGE of its height (fallen
/// in, walked off the bottom's edge) it is diving too.
const DIVE_LOOK: f64 = -0.25;
const PLUNGE: f64 = 0.15;
const SCRAMBLE: f64 = 1.5;
const CLIMB_OUT: f64 = 1.25;
/// On the ground it gets to the speed the keys ask at this rate (1/s), and by
/// at least this much (m/s²): it is there, or standing, at a definite moment
/// (toward it ever slower, it crept on for half a second after the keys were
/// let go).
const GRIP: f64 = 12.0;
const GRIP_LEAST: f64 = 10.0;
/// Space counts this long before it lands, and this long after it has walked
/// off an edge (seconds): pressed as one means it, a frame or two early or
/// late, the jump comes.
const JUMP_EARLY: f64 = 0.12;
const JUMP_LATE: f64 = 0.1;
/// How fast the eye comes after the feet when they have gone up or down a
/// step (1/s: it is there, to the last bit, some 0.6 s after), and how far
/// below its place it may be, of the height.
const EYE_EASE: f64 = 16.0;
const EYE_BEHIND: f64 = 0.4;
/// The highest ledge it steps up onto, of its height.
const STEP: f64 = 0.35;
/// Up on a ledge that it is not over yet, it goes on over it at least this
/// fast (m/s), and at this share of its way.
const ONTO: f64 = 1.0;
const ONTO_SHARE: f64 = 0.3;
/// R / F: times bigger or smaller a second (with Shift).
const GROW: f64 = 2.5;
const GROW_FAST: f64 = 12.0;

/// The fastest a new floor's arc carries the walker across, per person's
/// height (m/s): a far floor is a long lob, not a shot.
const ACROSS: f64 = 14.0;

/// What the keys say this frame.
#[derive(Clone, Copy, Debug, Default)]
pub struct Input {
    /// -1..1: back / forward, left / right
    pub forward: f64,
    pub right: f64,
    pub run: bool,
    /// the rocket pack held (right mouse button)
    pub jet: bool,
    /// jumps if standing (Space, as it goes down)
    pub jump: bool,
    /// 1 grows, -1 shrinks
    pub grow: f64,
    /// grow and shrink faster
    pub fast: bool,
}

pub struct Game {
    /// the bottom of the body
    pub feet: D3,
    pub vel: D3,
    pub height: f64,
    pub grounded: bool,
    /// the rocket is pushing (building up or dying away)
    pub jetting: bool,
    /// the rocket's power, 0..1 (SPOOL_UP, SPOOL_DOWN), and the power at which
    /// it holds the walker up at this lean under this gravity (above 1: it
    /// cannot)
    pub power: f64,
    pub lift: f64,
    /// how far it leans forward (radians; negative: back): with the look
    pub lean: f64,
    /// swimming under water: where it looks, neither sinking nor floating up,
    /// until its head is out again
    pub diving: bool,
    /// the share of the body under water (0: dry); whether it is scrambling
    /// out of the water (the water neither holds it back nor up), and the
    /// height of its feet when it began
    pub wet: f64,
    climbing: bool,
    climb_from: f64,
    /// a scramble got no further: none again until the keys are let go
    climb_spent: bool,
    /// when it started (the hint shows for a while)
    pub since: Instant,
    /// its frame (None: the world's, y up): set by a new floor
    pub frame: Option<M3>,
    turn: Option<Turn>,
    /// where its eye was (in the world) when it last began to keep still,
    /// and for how long it has stayed near; and whether it is at rest
    /// (`REST_BALL`): held where it is
    still: Option<(D3, f64)>,
    pub resting: bool,
    /// the compiled object it stands on, and how fast that carries it along
    /// (its frame, m/s; `vel` is against it while it stands)
    pub on: Option<u32>,
    pub carried: D3,
    /// seconds left in which a jump asked for in the air still comes, and in
    /// which one still can after walking off an edge (at this height)
    early: f64,
    late: f64,
    edge: f64,
    /// a jump was asked for in a frame of no time
    owed: bool,
    /// how far it has gone on its own feet (metres across; not what it stood
    /// on, with it): its steps are heard by that
    pub walked: f64,
    /// it stepped up onto a ledge and is not yet over it: it stands, for so
    /// much further across, on its way there (level, unit)
    over: f64,
    onto: D3,
    /// how far its eye is above its place on the body (below: negative), and
    /// how fast that changes: over steps and edges it comes along smoothly;
    /// how much of the last step went up ledges at once, and how fast the
    /// rest of it went up (m/s)
    ease: [f64; 2],
    lifted: f64,
    rising: f64,
    /// what stood in its way in the last step: the compiled object, and the
    /// way out of it (its frame)
    pub against: Vec<(u32, D3)>,
}

/// A new floor (the middle button): the walker's frame turning from `from`
/// by `angle` about `axis` (world) over `secs`, about its eye; and its eye
/// flying an arc under the new gravity (`fall`, world m/s²) from `start`
/// at `vel`, to stand on the point aimed at `land` seconds in. Something in
/// the way, or the keys, end the arc there; the turn goes on.
#[derive(Clone, Copy)]
struct Turn {
    from: M3,
    axis: D3,
    angle: f64,
    secs: f64,
    t: f64,
    start: D3,
    vel: D3,
    fall: D3,
    land: f64,
    flying: bool,
}

/// The scene's distance near the camera, as the frame draws it.
pub struct Probe<'a, 'c> {
    ctx: &'a Ctx<'c>,
    regs: &'a mut Regs,
    /// the frame the points it is asked about are in (None: the world's)
    frame: Option<M3>,
    /// the compiled objects the last eight distances were to (-1: none)
    who: [i32; 8],
    /// what is moving about by itself: how fast at a point (world, m/s), and
    /// whether it gives way when it is walked into (None: it stands still)
    loose: Option<Loose<'a>>,
}

pub type Loose<'a> = &'a dyn Fn(u32, D3) -> Option<(D3, bool)>;

impl<'a, 'c> Probe<'a, 'c> {
    pub fn new(ctx: &'a Ctx<'c>, regs: &'a mut Regs) -> Self {
        Probe { ctx, regs, frame: None, who: [-1; 8], loose: None }
    }

    /// The same, asked in a walker's frame.
    pub fn framed(self, frame: Option<M3>) -> Self {
        Probe { frame, ..self }
    }

    /// The same among things that move (`loose`).
    pub fn among(self, loose: Loose<'a>) -> Self {
        Probe { loose: Some(loose), ..self }
    }

    /// How fast object `who` moves at `p`, both in the probe's frame, and
    /// whether it gives way (None: it stands still).
    fn moving(&self, who: i32, p: D3) -> Option<(D3, bool)> {
        let (v, yields) = self.loose?(u32::try_from(who).ok()?, self.frame.map_or(p, |m| turn(m, p)))?;
        Some((self.frame.map_or(v, |m| unturn(m, v)), yields))
    }

    /// The distance at up to eight points (at most `radius`): as world
    /// points, and as offsets from the frame's anchor, which f32 holds finely
    /// near the camera (anchored fractals use those).
    fn dist(&mut self, pts: &[D3], radius: f64) -> [f64; 8] {
        let mut world = [[0.0; 3]; 8];
        let pts = match self.frame {
            Some(m) => {
                for (w, &p) in world.iter_mut().zip(pts) {
                    *w = turn(m, p);
                }
                &world[..pts.len()]
            }
            None => pts,
        };
        let a = self.ctx.anchor;
        let anchor = [a.x as f64, a.y as f64, a.z as f64];
        let lanes = |c: usize, rel: bool| {
            F8::from_array(std::array::from_fn(|l| {
                let p = pts[l.min(pts.len() - 1)];
                if rel { (p[c] - anchor[c]) as f32 } else { p[c] as f32 }
            }))
        };
        let p = V8::new(lanes(0, false), lanes(1, false), lanes(2, false));
        let dp = V8::new(lanes(0, true), lanes(1, true), lanes(2, true));
        let (d, who) = dist_query_at(self.ctx, self.regs, p, dp, radius as f32, M8::none_set(), &[]);
        self.who = who.to_array();
        d.to_array().map(f64::from)
    }

    /// Which way the distance grows at `p` (unit), from taps `eps` either
    /// side along each axis: where two surfaces meet (a floor and a step's
    /// face) an axis neither changes along gets exactly nothing, where four
    /// tetrahedral taps slid the walker sideways along the step.
    /// (A shape not anchored at the camera is f32 in world coordinates: for
    /// a tiny walker far from the origin, taps closer than a float step meet
    /// at one point and say nothing. Then wider taps, until they do.)
    fn normal(&mut self, p: D3, eps: f64, radius: f64) -> D3 {
        let mut eps = eps;
        for _ in 0..8 {
            let taps: [D3; 6] = std::array::from_fn(|i| {
                let mut q = p;
                q[i / 2] += if i % 2 == 0 { eps } else { -eps };
                q
            });
            let d = self.dist(&taps, radius);
            let g = [d[0] - d[1], d[2] - d[3], d[4] - d[5]];
            if len(g) > 0.0 {
                return unit(g);
            }
            eps *= 8.0;
        }
        [0.0; 3]
    }
}

impl Game {
    /// A walker whose eye is at `eye` (the camera): a person's height, or
    /// standing on what is below when that is nearer, and smaller still where
    /// the space around is tight. The eye stays where it is, unless the
    /// camera is inside something: then the body is pushed out.
    pub fn enter(probe: &mut Probe, eye: D3) -> Game {
        // what is below, sphere-traced to a person's eye height
        let mut down = None;
        let mut t = 0.0;
        for _ in 0..400 {
            let d = probe.dist(&[[eye[0], eye[1] - t, eye[2]]], HUMAN)[0];
            if d < (t * 1e-4).max(1e-13) {
                down = Some(t);
                break;
            }
            t += d;
            if t > HUMAN * EYE {
                break;
            }
        }
        let mut h = down.map_or(HUMAN, |t| (t / EYE).min(HUMAN)).clamp(MIN_HEIGHT, MAX_HEIGHT);
        for _ in 0..120 {
            let r = RADIUS * h;
            let d = probe.dist(&centres(feet_below(eye, h), h), 4.0 * r);
            if d[..3].iter().all(|&d| d >= 0.98 * r) || h <= MIN_HEIGHT {
                break;
            }
            h = (h * 0.8).max(MIN_HEIGHT);
        }
        let feet = resolve(probe, feet_below(eye, h), h, &mut Vec::new());
        Game::stand(probe, feet, h)
    }

    /// A walker of `height` at rest with its feet at `feet` (where one stood
    /// in a screenshot: put back as it was, not guessed again).
    pub fn stand(probe: &mut Probe, feet: D3, height: f64) -> Game {
        let height = height.clamp(MIN_HEIGHT, MAX_HEIGHT);
        let grounded = ground(probe, feet, height);
        Game { feet, vel: [0.0; 3], height, grounded, jetting: false, power: 0.0, lift: 0.0, lean: 0.0, diving: false, wet: 0.0, climbing: false, climb_from: 0.0, climb_spent: false, since: Instant::now(), frame: None, turn: None, still: None, resting: false, on: None, carried: [0.0; 3], early: 0.0, late: 0.0, edge: 0.0, owed: false, walked: 0.0, over: 0.0, onto: [0.0; 3], ease: [0.0; 2], lifted: 0.0, rising: 0.0, against: Vec::new() }
    }

    /// The world changed under it (the scene: an edit, something moving;
    /// the water's surface), or it is moved from outside: it is not at
    /// rest, until it has kept still again.
    pub fn stir(&mut self) {
        (self.still, self.resting) = (None, false);
    }

    /// Where the keys take it, standing, looking along `yaw`: across, m/s in
    /// its frame (wading is slower, the deeper the slower).
    pub fn heading(&self, yaw: f32, input: &Input) -> D3 {
        let speed = if input.run { RUN } else { WALK } * self.height / HUMAN * (1.0 - 0.6 * self.wet);
        scale(wish(yaw, input), speed)
    }

    /// How hard it can push now, of what it can standing: swimming or in the
    /// air it has nothing to push off, and climbing out of the water onto
    /// something it pulls itself up on that, not pushes it away.
    pub fn footing(&self) -> f64 {
        if self.climbing || self.turn.is_some() {
            0.0
        } else if self.grounded {
            1.0
        } else if self.wet > 0.2 {
            0.1
        } else {
            0.35
        }
    }

    /// What it stands on took it along by `by` (world).
    pub fn carry(&mut self, by: D3) {
        let by = self.frame.map_or(by, |m| unturn(m, by));
        self.feet = add(self.feet, by);
    }

    /// A direction of its frame, in the world, and back.
    pub fn to_world(&self, v: D3) -> D3 {
        self.world(v)
    }

    pub fn to_own(&self, v: D3) -> D3 {
        self.frame.map_or(v, |m| unturn(m, v))
    }

    /// One standing at `feet` (world) in `frame` (a screenshot's walker on a
    /// floor of its own).
    pub fn stand_in(probe: &mut Probe, feet: D3, height: f64, frame: Option<M3>) -> Game {
        probe.frame = frame;
        let local = frame.map_or(feet, |m| unturn(m, feet));
        Game { frame, ..Game::stand(probe, local, height) }
    }

    /// The eye, in the world: what the view is from.
    pub fn eye(&self) -> D3 {
        self.world([self.feet[0], self.feet[1] + EYE * self.height + self.ease[0], self.feet[2]])
    }

    /// Where the eye belongs on the body (the view may still be on its way
    /// there, after a step).
    fn head(&self) -> D3 {
        self.world([self.feet[0], self.feet[1] + EYE * self.height, self.feet[2]])
    }

    /// The feet went `up` a step at once (down: negative): the eye is where
    /// it was, and comes after them. (Below its place it is inside the body,
    /// so never in anything; above it, only as far as there is `room`.)
    fn stepped(&mut self, up: f64, room: f64) {
        self.ease[0] = (self.ease[0] - up).clamp(-EYE_BEHIND * self.height, room.max(0.0));
        self.lifted += up;
    }

    /// The eye, `dt` seconds further on its way after the feet: as a spring
    /// that does not swing over, the same however long the frames are.
    fn settle(&mut self, dt: f64) {
        let [e, v] = self.ease;
        if e == 0.0 && v == 0.0 {
            return;
        }
        let (w, c) = (EYE_EASE, v + EYE_EASE * e);
        let k = (-w * dt).exp();
        self.ease = [(e + c * dt) * k, (v - w * c * dt) * k];
        // (never out at the top of its head)
        let most = (1.0 - EYE - 0.02) * self.height;
        if self.ease[0] > most {
            self.ease = [most, self.ease[1].min(0.0)];
        }
        if self.ease[0].abs() < 2e-4 * self.height && self.ease[1].abs() < 4e-3 * self.height {
            self.ease = [0.0; 2];
        }
    }

    /// The feet, in the world.
    pub fn feet_world(&self) -> D3 {
        self.world(self.feet)
    }

    /// Which way is up for it, in the world.
    pub fn up(&self) -> D3 {
        self.world([0.0, 1.0, 0.0])
    }

    fn world(&self, p: D3) -> D3 {
        self.frame.map_or(p, |m| turn(m, p))
    }

    /// What is at `point` (world; its surface's `normal` there) becomes its
    /// floor: its down turns to the normal and it falls there, under the
    /// scene's `gravity` (a person's on Earth where there is none).
    pub fn new_floor(&mut self, point: D3, normal: D3, gravity: f64) {
        self.stir();
        let mut n = unit(normal);
        if len(n) == 0.0 {
            return;
        }
        // (the side it was aimed from: a sheet's or a plane's normal seen
        // from behind, or a fractal's thin wall's, can face away, and then
        // it fell away from the point instead of onto it)
        (self.ease, self.early, self.late, self.over) = ([0.0; 2], 0.0, 0.0, 0.0);
        let eye = self.eye();
        if dot(n, sub(eye, point)) < 0.0 {
            n = scale(n, -1.0);
        }
        let from = self.frame.unwrap_or(IDENTITY);
        let up = self.up();
        let c = dot(up, n).clamp(-1.0, 1.0);
        // (the shortest turn from up to the normal; straight over, about
        // its x)
        let mut axis = cross(up, n);
        if len(axis) < 1e-9 {
            axis = turn(from, [1.0, 0.0, 0.0]);
        }
        let angle = c.acos();
        let s = self.height / HUMAN;
        let g = if gravity > 0.0 { gravity } else { G } * s;
        // the eye's arc: from where it is to over the point, standing, as
        // long as falling that far from rest takes, at least as long as the
        // turn, and no faster across than ACROSS
        let end = add(point, scale(n, EYE * self.height));
        let rel = sub(end, eye);
        let drop = -dot(rel, n);
        let across = len(sub(rel, scale(n, dot(rel, n))));
        let secs = 0.35 + 0.45 * angle / std::f64::consts::PI;
        let land = (2.0 * drop.max(0.0) / g).sqrt().max(across / (ACROSS * s)).max(secs).max(0.5);
        let fall = scale(n, -g);
        let vel = scale(sub(rel, scale(fall, 0.5 * land * land)), 1.0 / land);
        self.turn = Some(Turn { from, axis: unit(axis), angle, secs, t: 0.0, start: eye, vel, fall, land, flying: true });
        self.grounded = false;
        (self.on, self.carried) = (None, [0.0; 3]);
        self.climbing = false;
        self.diving = false;
    }

    /// A step of a new floor's turn and arc: its frame turned on (the eye
    /// where it was, or where the arc has it), what it has of a velocity
    /// turned with it. Whether it flew the arc (nothing else moves it then).
    fn turning(&mut self, probe: &mut Probe, input: &Input, dt: f64) -> bool {
        let Some(mut tn) = self.turn else { return false };
        tn.t += dt;
        let k = (tn.t / tn.secs).min(1.0);
        let frame = mul(rotation(tn.axis, tn.angle * k * k * (3.0 - 2.0 * k)), tn.from);
        if input.forward != 0.0 || input.right != 0.0 || input.jump || input.jet {
            tn.flying = false;
        }
        let flying = tn.flying;
        let (eye, vel) = if flying {
            let t = tn.t.min(tn.land);
            (add(add(tn.start, scale(tn.vel, t)), scale(tn.fall, 0.5 * t * t)), add(tn.vel, scale(tn.fall, t)))
        } else {
            (self.head(), self.world(self.vel))
        };
        if tn.t >= tn.land {
            tn.flying = false;
        }
        let h = self.height;
        self.frame = Some(frame);
        probe.frame = self.frame;
        let feet = sub(unturn(frame, eye), [0.0, EYE * h, 0.0]);
        self.vel = unturn(frame, vel);
        if flying {
            // something in the way: it stops the arc, and the walker falls
            // on from there
            let mut met = Vec::new();
            self.feet = resolve(probe, feet, h, &mut met);
            if len(sub(self.feet, feet)) > 0.05 * RADIUS * h {
                tn.flying = false;
            }
            // landed: it stops (the arc came down at an angle)
            if !tn.flying {
                self.vel = [0.0, self.vel[1].min(0.0), 0.0];
            }
        } else {
            self.feet = feet;
        }
        self.turn = Some(tn);
        if k >= 1.0 && !tn.flying {
            // (straight again: the world's frame, where water and the rest
            // know their way about)
            let m = orthonormal(frame);
            let upright = (m[1][1] - 1.0).abs() < 1e-9;
            let to = if upright { IDENTITY } else { m };
            let (eye, vel) = (self.head(), self.world(self.vel));
            self.frame = (!upright).then_some(to);
            probe.frame = self.frame;
            self.feet = sub(unturn(to, eye), [0.0, EYE * h, 0.0]);
            self.vel = unturn(to, vel);
            self.turn = None;
        }
        flying
    }

    /// Out of what it is stuck in (where `resolve` finds no way out: inside
    /// a fractal): to the nearest place its body fits, at rest, as tall as
    /// it was. How far that was (nothing when it fits where it is), or None
    /// when nowhere within a kilometre (or ten thousand heights). (One that
    /// came into game mode inside a fractal is 10 nm tall, its way out
    /// perhaps a metre off.)
    pub fn get_out(&mut self, probe: &mut Probe) -> Option<f64> {
        self.stir();
        probe.frame = self.frame;
        let h = self.height;
        let feet = open_space(probe, self.feet, &centres([0.0; 3], h), 0.98 * RADIUS * h, (1e4 * h).max(1e3))?;
        let moved = len(sub(feet, self.feet));
        if moved > 0.0 {
            let (since, frame) = (self.since, self.frame);
            *self = Game::stand(probe, feet, h);
            (self.since, self.frame) = (since, frame);
        }
        Some(moved)
    }

    /// `dt` seconds of the walker looking along `yaw` and `pitch` (radians,
    /// up positive), doing what `input` says, under `gravity` (m/s², down:
    /// the scene's; a body of another size feels it scaled with it), with
    /// `water`'s surface height at (x, z) when the scene has water. Yaw and
    /// pitch are in its frame, the keys walk in it, and gravity pulls down it.
    pub fn step(&mut self, probe: &mut Probe, look: (f32, f32), input: &Input, dt: f64, gravity: f64, water: Option<&dyn Fn(f64, f64) -> f64>) {
        // (a frame of no time, of which a recording that draws every frame whole
        // has many between two of its own, changes nothing: that it got no
        // farther in it was taken for having been stopped, and going down
        // stairs it left the ground. The jump asked for in one is the next's)
        if dt <= 0.0 {
            self.owed |= input.jump;
            return;
        }
        let input = &Input { jump: input.jump | std::mem::take(&mut self.owed), ..*input };
        let asked = input.forward != 0.0 || input.right != 0.0 || input.jump || input.jet || input.grow != 0.0;
        if asked {
            self.stir();
        }
        if self.resting {
            // (the look still leans the rocket: its gauge's tick)
            self.lean = (-look.1 as f64).clamp(-LEAN, LEAN);
            self.lift = gravity.max(0.0) / (THRUST * G * self.lean.cos());
            return;
        }
        let (from, stood) = (self.feet, self.grounded);
        self.lifted = 0.0;
        self.advance(probe, look, input, dt, gravity, water);
        if stood && self.grounded && self.turn.is_none() {
            self.walked += (self.feet[0] - from[0]).hypot(self.feet[2] - from[2]);
        }
        // (walking, the eye's rise does not change all at once: over the
        // edge of a step, or where a slope begins, its feet's does. On a
        // slope it soon goes as they do, no way behind)
        let walked = stood && self.grounded && self.turn.is_none() && (self.vel[0] != 0.0 || self.vel[2] != 0.0) && dt > 0.0;
        let rising = if walked { (self.feet[1] - from[1] - self.lifted) / dt } else { 0.0 };
        if stood && self.grounded {
            self.ease[1] += self.rising - rising;
        }
        self.rising = rising;
        self.settle(dt);
        // (keeping still: nothing asked, no floor turning, the rocket run
        // down, and the eye near where the count began)
        let eye = self.eye();
        let quiet = !asked && self.turn.is_none() && self.power == 0.0 && self.ease == [0.0; 2];
        match self.still {
            Some((at, t)) if quiet && len(sub(eye, at)) < REST_BALL * self.height => {
                self.still = Some((at, t + dt));
                if t + dt >= REST_SECS {
                    self.resting = true;
                    self.vel = [0.0; 3];
                }
            }
            _ => self.still = quiet.then_some((eye, 0.0)),
        }
    }

    /// What `step` does, but for coming to rest.
    fn advance(&mut self, probe: &mut Probe, (yaw, pitch): (f32, f32), input: &Input, dt: f64, gravity: f64, water: Option<&dyn Fn(f64, f64) -> f64>) {
        probe.frame = self.frame;
        if self.turning(probe, input, dt) {
            return;
        }
        // (on a floor of its own the water's surface is not level for it)
        let water = if self.frame.is_some() { None } else { water };
        self.resize(probe, input, dt);
        let (h, s) = (self.height, self.height / HUMAN);
        let r = RADIUS * h;
        let g = gravity.max(0.0) * s;
        let (sy, cy) = (yaw as f64).sin_cos();
        let ahead = [-sy, 0.0, -cy];
        let wish = wish(yaw, input);
        // how much of it is under water (from the feet up), and whether its
        // eye is, by more than `by` of its height
        let wet_at = |f: D3| water.map_or(0.0, |w| ((w(f[0], f[2]) - f[1]) / h).clamp(0.0, 1.0));
        let eye_under = |f: D3, by: f64| water.is_some_and(|w| w(f[0], f[2]) > f[1] + (EYE + by) * h);
        self.wet = wet_at(self.feet);
        // under water it swims along the look, up and down too
        let (sp, cp) = (pitch as f64).sin_cos();
        let look = [-sy * cp, sp, -cy * cp];
        let mut dive_wish = add(scale(look, input.forward), scale([cy, 0.0, -sy], input.right));
        if len(dive_wish) > 1.0 {
            dive_wish = unit(dive_wish);
        }
        let target = self.heading(yaw, input);
        let speed = if input.run { RUN } else { WALK } * s * (1.0 - 0.6 * self.wet);
        let swim = if input.run { SWIM_RUN } else { SWIM } * s;
        // the rocket is on its back: looking down it leans forward and the
        // push tips forward, looking up back; never past LEAN
        self.lean = (-pitch as f64).clamp(-LEAN, LEAN);
        let push = add(scale(ahead, self.lean.sin()), [0.0, self.lean.cos(), 0.0]);
        self.lift = gravity.max(0.0) / (THRUST * G * self.lean.cos());
        // in the water, Space kicks up (out at the surface, onto a low edge;
        // under water, toward the surface); at the surface looking down, it
        // dives: head first, under
        if input.jump && !self.grounded && (self.diving || self.wet > 0.2) {
            if !self.diving && (pitch as f64) < DIVE_LOOK {
                self.diving = true;
                self.climbing = false;
                self.vel = [look[0] * KICK * s, -KICK * s, look[2] * KICK * s];
            } else {
                self.vel[1] = self.vel[1].max(KICK * s);
            }
        }
        let dry = !self.diving && !self.climbing && self.wet <= 0.2;
        if input.jump && dry {
            self.early = JUMP_EARLY;
        }
        // (off an edge just now, it jumps as from it; one jump for one press,
        // and none from the air after a jump)
        if self.early > 0.0 && (self.grounded || (dry && self.late > 0.0)) || input.jump && self.grounded {
            (self.early, self.late, self.over) = (0.0, 0.0, 0.0);
            self.vel[1] = JUMP * s;
            // with a direction held, a leap that way: at least the speed the
            // keys walk (run) at, and a push more
            if len(wish) > 0.1 {
                let d = unit(wish);
                let want = speed * len(wish) + LEAP * s;
                let along = dot(self.vel, d);
                if along < want {
                    self.vel = add(self.vel, scale(d, want - along));
                }
            }
            self.leave();
        }
        self.early = if dry { (self.early - dt).max(0.0) } else { 0.0 };
        self.late = if dry && self.power == 0.0 { (self.late - dt).max(0.0) } else { 0.0 };
        self.against.clear();
        // in steps of at most half a sphere's radius: a wall or a floor
        // thinner than that is never passed through
        let most = len(self.vel) + speed.max(swim) + (CLIMB + JUMP + LEAP + (G + g / s.max(1e-300)) * dt) * s;
        let n = (most * dt / (0.5 * r)).ceil().clamp(1.0, 256.0) as usize;
        let ds = dt / n as f64;
        for _ in 0..n {
            let wet = wet_at(self.feet);
            // diving: until the head comes up out of the water (not on the
            // way down from the surface), it stands on the bottom, or the
            // rocket fires; under water with nothing to stand on (fallen in,
            // off the bottom's edge, jumped up from it), diving again
            if self.diving && (self.grounded || self.power > 0.0 || (self.vel[1] >= 0.0 && !eye_under(self.feet, 0.0))) {
                self.diving = false;
            }
            if !self.diving && !self.grounded && !self.climbing && self.power == 0.0 && eye_under(self.feet, PLUNGE) {
                self.diving = true;
            }
            let swimming = !self.grounded && !self.diving && (wet > 0.3 || self.climbing);
            // (stepped up onto a ledge, it goes on until it is over it,
            // whatever the keys do meanwhile: let go of just then, it stood
            // in the air before it. Unless they take it back: then it goes
            // down again as off any ledge)
            let mut target = target;
            if self.over > 0.0 {
                let along = dot(target, self.onto);
                if along > -0.1 * WALK * s {
                    target = add(target, scale(self.onto, ((ONTO * s).max(ONTO_SHARE * len(target)) - along).max(0.0)));
                } else {
                    self.over = 0.0;
                }
            }
            if self.grounded {
                // across: toward what the keys ask, quickly, and all the way
                let to = [target[0] - self.vel[0], 0.0, target[2] - self.vel[2]];
                let far = len(to);
                let by = (far * (1.0 - (-GRIP * ds).exp())).max(GRIP_LEAST * s * ds);
                self.vel = if by >= far { [target[0], self.vel[1], target[2]] } else { add(self.vel, scale(to, by / far)) };
            } else if self.diving {
                // under water: toward what the keys ask along the look, as
                // fast as one swims; still when they ask nothing
                let k = 1.0 - (-SWIM_GRIP * ds).exp();
                for (c, v) in self.vel.iter_mut().enumerate() {
                    *v += (dive_wish[c] * swim - *v) * k;
                }
            } else if swimming {
                // swimming (or scrambling out): toward what the keys ask, as
                // fast as one swims
                let k = 1.0 - (-SWIM_GRIP * ds).exp();
                self.vel[0] += (wish[0] * swim - self.vel[0]) * k;
                self.vel[2] += (wish[2] * swim - self.vel[2]) * k;
            } else {
                // in the air: the keys nudge it, the air slows it (and the
                // water, as much as it is in it)
                let k = (-(DRAG + WATER_DRAG_ACROSS * wet / FLOAT) * ds).exp();
                self.vel[0] = self.vel[0] * k + wish[0] * AIR * s * ds;
                self.vel[2] = self.vel[2] * k + wish[2] * AIR * s * ds;
            }
            // (standing, no gravity: it would sink by less than the push out
            // of the floor, then be pushed back, and the view would never
            // settle; rising off it, gravity again. Buoyancy: the water's
            // push, its weight at FLOAT under. Standing, it keeps to the
            // bottom however deep: it walks into deep water; diving, neither)
            let buoy = if self.climbing { 0.0 } else { g * wet / FLOAT };
            if !self.diving && (!self.grounded || self.vel[1] > 0.0) {
                self.vel[1] += (buoy - g) * ds;
                if wet > 0.0 && !self.climbing {
                    // the water stops its bobbing within a second or two
                    self.vel[1] *= (-WATER_DRAG * (wet / FLOAT).min(1.0) * ds).exp();
                }
            }
            // the rocket builds up while held and dies away when let go
            self.power = if input.jet { (self.power + ds / SPOOL_UP).min(1.0) } else { (self.power - ds / SPOOL_DOWN).max(0.0) };
            if self.power > 0.0 {
                let a = THRUST * G * self.power * s * ds;
                self.vel[0] += push[0] * a;
                self.vel[2] += push[2] * a;
                // standing, the ground carries the weight: only a push past
                // gravity lifts it (less had it hop off and back every other
                // step, the keys working only half the time)
                let up = if self.grounded { (push[1] * a - g * ds).max(0.0) } else { push[1] * a };
                if self.vel[1] < CLIMB * s {
                    self.vel[1] = (self.vel[1] + up).min(CLIMB * s);
                }
            }
            self.vel[1] = self.vel[1].max(-FALL * s);
            self.jetting = self.power > 0.0;
            let (was, vel, from) = (self.grounded, self.vel, self.feet);
            let (mut blocked, wall) = self.walk(probe, scale(self.vel, ds));
            // walked into a ledge no higher than STEP: up onto it at once and
            // on as fast as before, the eye coming after (it hopped, stopping
            // before each; and a flight of stairs it did not get up at all).
            // (not onto what is giving way: that it shoves along)
            if was && let Some(n) = wall
                && dot(n, wish) < -0.2 * len(wish)
                && let onto = unit([-n[0], 0.0, -n[2]])
                && let Some(rise) = ledge(probe, self.feet, h, onto)
            {
                let done = sub(self.feet, from);
                self.feet[1] += rise + 1e-3 * r;
                self.stepped(rise + 1e-3 * r, 0.0);
                (self.vel, self.grounded, self.over, self.onto) = (vel, true, 2.0 * r, onto);
                blocked = self.walk(probe, [vel[0] * ds - done[0], 0.0, vel[2] * ds - done[2]]).0;
            }
            let blocked = blocked != Blocked::Not;
            if self.climbing && (self.grounded || self.vel[1] <= 0.0) {
                // (ended without standing: spent, whatever stopped it)
                self.climb_spent = !self.grounded;
                self.climbing = false;
            }
            // swam into something it cannot stand on (an island's rock, a
            // ledge): it scrambles up it while the keys push into it, until it
            // is over the top, at most CLIMB_OUT of its height above where it
            // began (not up a cliff; an overhang or a branch stops it)
            // One try per push: one that ends without it standing (a cliff
            // higher than CLIMB_OUT, a branch overhead) falls back and waits
            // for the keys to be let go (re-armed, it climbed a cliff, fell
            // and climbed again for ever). The rocket takes over from it.
            if len(wish) < 0.1 || self.grounded {
                self.climb_spent = false;
            }
            if self.power > 0.0 {
                self.climbing = false;
            }
            if swimming && blocked && len(wish) > 0.1 && self.power == 0.0 && (self.climbing || !self.climb_spent) {
                if !self.climbing {
                    self.climbing = true;
                    self.climb_from = self.feet[1];
                }
                if self.feet[1] < self.climb_from + CLIMB_OUT * h {
                    self.vel[1] = self.vel[1].max(SCRAMBLE * s);
                }
            } else if self.climbing && !blocked && len(wish) > 0.1 {
                // over the edge: onto the top at walking pace (at swimming
                // pace it slid back off the lip)
                let on = scale(unit(wish), WALK * s);
                self.vel[0] = on[0];
                self.vel[2] = on[2];
            }
        }
    }

    /// Off what it stands on: what that carried it along at is its own now
    /// (as much as it can run at twice over: it is not flung off).
    fn leave(&mut self) {
        (self.grounded, self.over) = (false, 0.0);
        let (v, most) = (len(self.carried), 2.0 * RUN * self.height / HUMAN);
        self.vel = add(self.vel, scale(self.carried, if v > most { most / v } else { 1.0 }));
        self.carried = [0.0; 3];
    }

    /// Moves the body by `delta`, sliding along what it meets; whether
    /// something stopped most of its move across, and the way out of what
    /// stands fast in its way, if anything does.
    fn walk(&mut self, probe: &mut Probe, delta: D3) -> (Blocked, Option<D3>) {
        let h = self.height;
        let r = RADIUS * h;
        let start = self.feet;
        let mut met = Vec::new();
        let end = resolve(probe, add(start, delta), h, &mut met);
        let across = [delta[0], 0.0, delta[2]];
        let want = len(across);
        let fell = self.vel[1];
        let blocked = want > 1e-3 * r && dot(sub(end, start), across) / want < 0.5 * want;
        self.feet = end;
        let (mut way, mut wall) = (Blocked::Not, None::<D3>);
        // nothing of the velocity goes on into what it pushed against: a
        // floor stops the fall, a ceiling the rise, a wall the walk into it
        // (across only: where a floor meets a wall the normal leans, and the
        // walk into the corner turned into a leap up)
        for (n, who) in met {
            let moves = probe.moving(who, end);
            if n[1] <= 0.7 && let Ok(o) = u32::try_from(who) {
                if blocked && way != Blocked::Fast {
                    way = if moves.is_some_and(|m| m.1) { Blocked::Yields } else { Blocked::Fast };
                }
                if !moves.is_some_and(|m| m.1) && wall.is_none_or(|w| dot(n, across) < dot(w, across)) {
                    wall = Some(n);
                }
                if !self.against.iter().any(|(a, m)| *a == o && dot(*m, n) > 0.99) && self.against.len() < 16 {
                    self.against.push((o, n));
                }
            }
            if n[1] > 0.7 {
                self.vel[1] = self.vel[1].max(0.0);
            } else if n[1] < -0.7 {
                self.vel[1] = self.vel[1].min(0.0);
            } else if self.vel[1] < 0.0 && n[1] > 0.0 && dot(self.vel, n) < 0.0 {
                // falling onto a slope too steep to stand on: it slides down
                // it, its fall into it stopped (else that built up while the
                // slope held it, and it bounced on it: a swimmer against an
                // island's rock below the waterline)
                // (and never makes a rise of it: a running leap onto a steep
                // slope turned its speed across into a launch up)
                self.vel = sub(self.vel, scale(n, dot(self.vel, n)));
                self.vel[1] = self.vel[1].min(0.0);
            } else {
                let w = unit([n[0], 0.0, n[2]]);
                // (behind what gives way it goes on as fast as that: stopped
                // at it, it started anew at every step, and what it shoved
                // went by fits. What comes at it gives it no speed)
                let goes = moves.map_or(0.0, |(v, _)| dot(v, w).min(0.0));
                let vn = dot(self.vel, w);
                if vn < goes {
                    self.vel = add(self.vel, scale(w, goes - vn));
                }
            }
        }
        // (rising off it, as a jump starts, it is not standing: the ground's
        // grip took a leap's push away)
        // (stepped up onto a ledge, it stands on that though its middle is
        // not yet over it, for as long as it goes on: stopped, it does not)
        let moved = sub(end, start);
        let moved = len([moved[0], 0.0, moved[2]]);
        let floor = ground(probe, self.feet, h);
        let under = probe.who[0];
        // (down a step it goes as it does up one: on its feet, no steeper
        // than so much of its way across, as long as there is something to
        // stand on within a step's height; off the top of a flight of stairs
        // it sailed over half of them)
        let onward = unit(sub(end, start));
        let onward = unit([onward[0], 0.0, onward[2]]);
        let down = self.grounded && self.over == 0.0 && self.vel[1] <= 0.0 && self.power == 0.0 && moved > 1e-3 * want && moved > 0.0;
        let floor = floor || down && way_down(probe, self.feet, h, onward);
        self.over = if floor || moved <= 1e-3 * want { 0.0 } else { (self.over - moved).max(0.0) };
        let stood = std::mem::replace(&mut self.grounded, self.vel[1] <= 0.0 && (floor || self.over > 0.0));
        if stood && !self.grounded {
            if self.vel[1] <= 0.0 {
                (self.late, self.edge) = (JUMP_LATE, self.feet[1]);
            }
            self.leave();
        }
        if self.grounded {
            self.on = u32::try_from(under).ok();
            self.carried = probe.moving(under, self.feet).map_or([0.0; 3], |m| m.0);
            if !stood {
                // (come down on something moving: from here on its speed is
                // against that)
                self.vel = sub(self.vel, self.carried);
                // (down a step: the eye does not stop with the feet, all at
                // once, but comes to its place; landing from a jump or a
                // fall is felt)
                if fell < 0.0 && self.edge - self.feet[1] < STEP * h && self.edge > self.feet[1] {
                    self.ease[1] += fell.max(-3.0 * h);
                }
            }
            self.edge = f64::NEG_INFINITY;
            self.vel[1] = 0.0;
            // down to the ground it stands on (walking down a slope or off a
            // low step, without gravity it would float off it): the gap
            // under its lowest point, where a wall beside is a radius away
            let c = centres(self.feet, h)[0];
            let gap = probe.dist(&[[c[0], c[1] - r, c[2]]], 4.0 * r)[0];
            // (not down past an edge beside it, which it would overlap then)
            if gap > 2e-3 * r && gap < 0.5 * r && probe.dist(&[[c[0], c[1] - gap, c[2]]], 4.0 * r)[0] > 0.98 * r {
                // (more than any slope it walks down: a step, the last of
                // which it goes down as it did the rest)
                let step = gap > 1.3 * moved + 0.05 * r;
                self.feet[1] -= if step && down { 1.3 * moved } else { gap - 1e-3 * r };
                if step && !down {
                    let head = probe.dist(&[centres(self.feet, h)[2]], 4.0 * r)[0];
                    self.stepped(-gap, (1.0 - EYE) * h - 0.02 * h + (head - r).max(0.0));
                }
            } else if gap > 2e-3 * r && down {
                // (over an edge: round it as a wheel rolls, unless the way
                // goes up again just ahead; a wall there is no way up)
                let (most, ahead) = (1.3 * moved, add(self.feet, scale(onward, 0.5 * r)));
                let here = lower(probe, self.feet, h, most).unwrap_or(0.0);
                self.feet[1] -= match lower(probe, ahead, h, most) {
                    Some(there) => there.min(here),
                    None if step_above(probe, ahead, h) => 0.0,
                    None => here,
                };
            }
        } else {
            self.on = None;
        }
        // (blocked by nothing that says what it is: fast)
        (if blocked && way == Blocked::Not { Blocked::Fast } else { way }, wall)
    }

    /// R / F: grows or shrinks the body with its feet where they are; it
    /// grows only where it fits (pushed aside a little at most).
    fn resize(&mut self, probe: &mut Probe, input: &Input, dt: f64) {
        if input.grow == 0.0 {
            return;
        }
        let rate = if input.fast { GROW_FAST } else { GROW };
        let h = (self.height * rate.powf(input.grow * dt)).clamp(MIN_HEIGHT, MAX_HEIGHT);
        if h <= self.height {
            self.set_height(h);
            return;
        }
        let r = RADIUS * h;
        let f = resolve(probe, self.feet, h, &mut Vec::new());
        let d = probe.dist(&centres(f, h), 4.0 * r);
        if d[..3].iter().all(|&d| d >= 0.97 * r) && len(sub(f, self.feet)) < 0.5 * r {
            self.feet = f;
            self.set_height(h);
        }
    }

    /// A new height, its speed scaled with it: so many heights a second at
    /// any size (shrunk in mid-flight at full speed, it shot away and through
    /// walls, its gravity shrunk with it).
    fn set_height(&mut self, h: f64) {
        self.vel = scale(self.vel, h / self.height);
        self.ease = self.ease.map(|e| e * h / self.height);
        self.height = h;
    }
}

/// Whether something stopped most of a move: something that stands fast, or
/// something that is giving way.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Blocked {
    Not,
    Yields,
    Fast,
}

/// The way the keys point, looking along `yaw`: across, at most 1 long.
fn wish(yaw: f32, input: &Input) -> D3 {
    let (sy, cy) = (yaw as f64).sin_cos();
    let w = add(scale([-sy, 0.0, -cy], input.forward), scale([cy, 0.0, -sy], input.right));
    let l = len(w);
    if l > 1.0 { scale(w, 1.0 / l) } else { w }
}

/// How far up a body (feet `f`, `h` tall) has to go to stand on what is in
/// its way along `dir` (level), when that is one to step onto: more than a
/// crumb, no higher than STEP, with room for it on the way and there. It
/// need not come to stand all over it: on a stair it stands on an edge, its
/// front already over the next. (Asked for room a body's breadth in, it got
/// up no stairs at all.)
pub fn ledge(probe: &mut Probe, f: D3, h: f64, dir: D3) -> Option<f64> {
    let r = RADIUS * h;
    let at = |a: f64, up: f64| add(add(f, scale(dir, a)), [0.0, up, 0.0]);
    for k in 1..=5 {
        let a = 0.25 * k as f64 * r;
        // (the lowest it is free at there, felt for in eighths, three times:
        // to a thousandth of its height)
        let (mut rise, mut from, mut part) = (0.0, 0.0, (STEP * h - 0.15 * r) / 8.0);
        for _ in 0..3 {
            let up: [f64; 8] = std::array::from_fn(|i| from + part * (i + 1) as f64);
            let d = probe.dist(&up.map(|u| centres(at(a, u), h)[0]), 4.0 * r);
            // (none: a wall)
            let i = d.iter().position(|&d| d >= 0.995 * r)?;
            (rise, from, part) = (up[i], up[i] - part, part / 8.0);
        }
        let on = at(a, rise);
        // (it can stand there: on a level place or an edge, not a slope too
        // steep to walk up)
        let c = centres(on, h);
        if rise < 0.05 * r || !ground(probe, on, h) || probe.normal(c[0], 0.05 * r, 4.0 * r)[1] <= 0.7 {
            continue;
        }
        let way = centres(at(0.0, rise), h);
        let d = probe.dist(&[c[0], c[1], c[2], way[0], way[1], way[2]], 4.0 * r);
        return d[..6].iter().all(|&d| d >= 0.9 * r).then_some(rise);
    }
    None
}

/// How far straight down a body (feet `f`, `h` tall) can go before its foot
/// is on something, at most `most` (to a thousandth of that); None where it
/// is in something already.
fn lower(probe: &mut Probe, f: D3, h: f64, most: f64) -> Option<f64> {
    let r = RADIUS * h;
    if probe.dist(&[centres(f, h)[0]], 4.0 * r)[0] < 0.995 * r {
        return None;
    }
    let (mut free, mut part) = (0.0, most / 8.0);
    for _ in 0..3 {
        let down: [f64; 8] = std::array::from_fn(|i| free + part * (i + 1) as f64);
        let d = probe.dist(&down.map(|t| centres([f[0], f[1] - t, f[2]], h)[0]), 4.0 * r);
        let Some(i) = d.iter().position(|&d| d < 0.995 * r) else { return Some(down[7]) };
        (free, part) = (free + part * i as f64, part / 8.0);
    }
    Some(free)
}

/// Whether there is something to stand on just ahead (`dir`, level) of a
/// body at `f`, no farther down than a step: a little over its breadth away,
/// or as far as it gets where a wall is nearer than that.
fn way_down(probe: &mut Probe, f: D3, h: f64, dir: D3) -> bool {
    let r = RADIUS * h;
    let at = |a: f64| add(f, scale(dir, a * r));
    if [1.0, 1.4].iter().any(|k| step_below(probe, at(*k), h)) {
        return true;
    }
    let (mut free, mut part) = (0.0, 0.125);
    for _ in 0..2 {
        let on: [f64; 8] = std::array::from_fn(|i| free + part * (i + 1) as f64);
        let d = probe.dist(&on.map(|a| centres(at(a), h)[0]), 4.0 * r);
        let Some(i) = d.iter().position(|&d| d < 0.995 * r) else { return false };
        (free, part) = (free + part * i as f64, part / 8.0);
    }
    step_below(probe, at(free), h)
}

/// Whether there is something to stand on below a body at `f`, no farther
/// down than a step. (Where it would be in something, only what it could
/// step up onto counts: a wall there was taken for a floor, and off an edge
/// toward one, or along the wall of a shaft, it walked on nothing.)
fn step_below(probe: &mut Probe, f: D3, h: f64) -> bool {
    let most = 1.02 * STEP * h;
    match lower(probe, f, h, most) {
        Some(t) => t < 0.999 * most && ground(probe, [f[0], f[1] - t, f[2]], h),
        None => step_above(probe, f, h),
    }
}

/// Whether what a body at `f` would be in is something it can stand on, no
/// farther up than a step: the far side of a gap that it has sunk into a
/// little on its way across.
fn step_above(probe: &mut Probe, f: D3, h: f64) -> bool {
    let up = STEP * h;
    let top = [f[0], f[1] + up, f[2]];
    let Some(t) = lower(probe, top, h, up) else { return false };
    let on = [f[0], top[1] - t, f[2]];
    ground(probe, on, h) && probe.normal(centres(on, h)[0], 0.05 * RADIUS * h, 4.0 * RADIUS * h)[1] > 0.7
}

/// The feet of a body `h` tall whose eye is at `eye`.
fn feet_below(eye: D3, h: f64) -> D3 {
    [eye[0], eye[1] - EYE * h, eye[2]]
}

/// The centres of the body's spheres: feet `f`, `h` tall.
fn centres(f: D3, h: f64) -> [D3; 3] {
    let r = RADIUS * h;
    [0.0, 0.5, 1.0].map(|k| [f[0], f[1] + r + k * (h - 2.0 * r), f[2]])
}

/// The feet once the body (`h` tall) is pushed out of what it overlaps,
/// deepest overlap first; the directions it was pushed in go into `met`,
/// and which compiled objects those were out of.
fn resolve(probe: &mut Probe, mut f: D3, h: f64, met: &mut Vec<(D3, i32)>) -> D3 {
    let r = RADIUS * h;
    for _ in 0..6 {
        let c = centres(f, h);
        let d = probe.dist(&c, 4.0 * r);
        let (i, di) = (0..3).map(|i| (i, d[i])).fold((0, f64::INFINITY), |a, b| if b.1 < a.1 { b } else { a });
        if di >= r {
            break;
        }
        let who = probe.who[i];
        let n = probe.normal(c[i], 0.05 * r, 4.0 * r);
        if !n.iter().all(|c| c.is_finite()) || len(n) < 0.5 {
            break;
        }
        // (out of a floor it can stand on, straight up: standing it does not
        // creep down a gentle slope, or sideways off an uneven floor)
        let push = if i == 0 && n[1] > 0.7 { [0.0, (r - di + 1e-3 * r) / n[1], 0.0] } else { scale(n, r - di + 1e-3 * r) };
        f = add(f, push);
        met.push((n, who));
    }
    f
}

/// Whether the body stands on something: half a radius below its lowest
/// sphere's centre, a surface it could stand on (up to about 50 degrees)
/// is nearer than a wall beside it would be. (The nearest surface's normal
/// said "wall" at the foot of a step, where the step's face is nearer than
/// the floor.)
fn ground(probe: &mut Probe, f: D3, h: f64) -> bool {
    let r = RADIUS * h;
    let c = centres(f, h)[0];
    probe.dist(&[[c[0], c[1] - 0.5 * r, c[2]]], 4.0 * r)[0] < 0.73 * r
}

/// The nearest place to `at` where a body has room: each of its points
/// (`body`, offsets from it) at least `room` from anything solid. `at`
/// itself when it has; None when nowhere within `reach` has. Looked for on
/// spheres round `at`, growing outward; on the first with an open
/// direction, each open one is halved back toward the sphere before, and
/// the nearest kept. Only whether a point has room counts: inside a
/// fractal the distance is nothing or noise, no guide to the way out.
pub fn open_space(probe: &mut Probe, at: D3, body: &[D3], room: f64, reach: f64) -> Option<D3> {
    if fits(probe, &[at], body, room)[0] {
        return Some(at);
    }
    let dirs = all_round();
    let (mut inner, mut r) = (0.0, room);
    while r <= reach {
        let sphere: Vec<D3> = dirs.iter().map(|&u| add(at, scale(u, r))).collect();
        let open = fits(probe, &sphere, body, room);
        if open.contains(&true) {
            let mut best = (f64::INFINITY, at);
            for (&u, _) in dirs.iter().zip(&open).filter(|(_, o)| **o) {
                let (mut lo, mut hi) = (inner, r);
                for _ in 0..10 {
                    let mid = 0.5 * (lo + hi);
                    if fits(probe, &[add(at, scale(u, mid))], body, room)[0] {
                        hi = mid;
                    } else {
                        lo = mid;
                    }
                }
                if hi < best.0 {
                    best = (hi, add(at, scale(u, hi)));
                }
            }
            return Some(best.1);
        }
        inner = r;
        r *= 1.15;
    }
    None
}

/// Whether a body (its points `body`, offsets) at each of `at` has `room`
/// round every point.
fn fits(probe: &mut Probe, at: &[D3], body: &[D3], room: f64) -> Vec<bool> {
    let pts: Vec<D3> = at.iter().flat_map(|&a| body.iter().map(move |&b| add(a, b))).collect();
    let mut ok = vec![true; at.len()];
    for (k, chunk) in pts.chunks(8).enumerate() {
        let d = probe.dist(chunk, 2.0 * room);
        for (j, &d) in d[..chunk.len()].iter().enumerate() {
            if d.is_nan() || d < room {
                ok[(8 * k + j) / body.len()] = false;
            }
        }
    }
    ok
}

/// 128 directions spread evenly over the sphere (a Fibonacci spiral).
fn all_round() -> [D3; 128] {
    let turn = std::f64::consts::PI * (3.0 - 5f64.sqrt());
    std::array::from_fn(|i| {
        let y = 1.0 - (i as f64 + 0.5) / 64.0;
        let s = (1.0 - y * y).sqrt();
        let a = turn * i as f64;
        [s * a.cos(), y, s * a.sin()]
    })
}

const IDENTITY: M3 = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];

/// `p` turned by `m` (from its frame into the world).
fn turn(m: M3, p: D3) -> D3 {
    [dot(m[0], p), dot(m[1], p), dot(m[2], p)]
}

/// `p` turned back by `m` (from the world into its frame).
fn unturn(m: M3, p: D3) -> D3 {
    [0, 1, 2].map(|c| m[0][c] * p[0] + m[1][c] * p[1] + m[2][c] * p[2])
}

fn mul(a: M3, b: M3) -> M3 {
    a.map(|r| [0, 1, 2].map(|c| r[0] * b[0][c] + r[1] * b[1][c] + r[2] * b[2][c]))
}

/// A turn by `angle` (radians) about the unit `axis`.
fn rotation(axis: D3, angle: f64) -> M3 {
    let (s, c) = angle.sin_cos();
    let [x, y, z] = axis;
    let t = 1.0 - c;
    [[t * x * x + c, t * x * y - s * z, t * x * z + s * y], [t * x * y + s * z, t * y * y + c, t * y * z - s * x], [t * x * z - s * y, t * y * z + s * x, t * z * z + c]]
}

/// `m` made a rotation again (the rounding of many turns taken out).
fn orthonormal(m: M3) -> M3 {
    let cols = |c: usize| [m[0][c], m[1][c], m[2][c]];
    let y = unit(cols(1));
    let x = unit(sub(cols(0), scale(y, dot(cols(0), y))));
    let z = cross(x, y);
    [[x[0], y[0], z[0]], [x[1], y[1], z[1]], [x[2], y[2], z[2]]]
}

/// The look (yaw, pitch: radians, in a frame) that sees the way the look
/// in frame `from` does, in frame `to`: kept level in `to`.
pub fn carry_look(from: Option<M3>, to: Option<M3>, (yaw, pitch): (f32, f32)) -> (f32, f32) {
    let (sy, cy) = (yaw as f64).sin_cos();
    let (sp, cp) = (pitch as f64).sin_cos();
    let (from, to) = (from.unwrap_or(IDENTITY), to.unwrap_or(IDENTITY));
    let f = unturn(to, turn(from, [-sy * cp, sp, -cy * cp]));
    let r = unturn(to, turn(from, [cy, 0.0, -sy]));
    let pitch = f[1].clamp(-1.0, 1.0).asin().clamp(-1.55, 1.55);
    // (its heading from the look, or, looking nearly straight up or down,
    // from its right)
    let yaw = if f[0].hypot(f[2]) > 0.3 { (-f[0]).atan2(-f[2]) } else { (-r[2]).atan2(r[0]) };
    (yaw as f32, pitch as f32)
}

fn cross(a: D3, b: D3) -> D3 {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

fn add(a: D3, b: D3) -> D3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

fn sub(a: D3, b: D3) -> D3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn scale(a: D3, k: f64) -> D3 {
    [a[0] * k, a[1] * k, a[2] * k]
}

fn dot(a: D3, b: D3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn len(a: D3) -> f64 {
    dot(a, a).sqrt()
}

fn unit(a: D3) -> D3 {
    scale(a, 1.0 / len(a).max(1e-300))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::camera::Camera;
    use crate::scene::{Scene, TerrainCache};
    use crate::settings::Settings;

    fn scene(objects: serde_json::Value) -> Scene {
        Scene::from_value(&serde_json::json!({ "objects": objects }), &mut TerrainCache::default()).unwrap()
    }

    /// The camera at `eye` looking along `yaw`, set up for a 640 x 360 view.
    fn camera(eye: D3, yaw: f32) -> Camera {
        let mut c = Camera::new(crate::math::Vec3::ZERO, yaw, 0.0, 60.0);
        c.set_exact(eye);
        c.setup(640, 360);
        c
    }

    fn spawn(sc: &Scene, eye: D3) -> Game {
        crate::render::view_query(sc, &camera(eye, 0.0), &Settings::default(), |ctx, regs| Game::enter(&mut Probe::new(ctx, regs), eye))
    }

    /// `secs` of 60 Hz frames doing `input`, looking along `yaw` (level),
    /// on Earth.
    fn run(sc: &Scene, g: &mut Game, yaw: f32, input: Input, secs: f64) {
        run_at(sc, g, (yaw, 0.0), input, secs, G);
    }

    /// `secs` of 60 Hz frames doing `input`, looking along `(yaw, pitch)`,
    /// under `gravity`.
    fn run_at(sc: &Scene, g: &mut Game, (yaw, pitch): (f32, f32), input: Input, secs: f64, gravity: f64) {
        run_in(sc, g, (yaw, pitch), input, secs, gravity, None);
    }

    /// As run_at, with water whose surface is at `water`'s height.
    fn run_in(sc: &Scene, g: &mut Game, (yaw, pitch): (f32, f32), input: Input, secs: f64, gravity: f64, water: Option<&dyn Fn(f64, f64) -> f64>) {
        let s = Settings::default();
        let dt = 1.0 / 60.0;
        for _ in 0..(secs / dt).round() as usize {
            let cam = camera(g.eye(), yaw);
            crate::render::view_query(sc, &cam, &s, |ctx, regs| g.step(&mut Probe::new(ctx, regs), (yaw, pitch), &input, dt, gravity, water));
        }
    }

    const IDLE: Input = Input { forward: 0.0, right: 0.0, run: false, jet: false, jump: false, grow: 0.0, fast: false };

    /// Standing with nothing held, the walker comes to rest and its eye then
    /// holds still, exactly: on a fractal too (the sunbeams scene's Menger
    /// sponge, entered from beside it: it drops onto it, half a hand tall,
    /// and its eye then moved a few nanometres at every step for good, so
    /// the view never stood still and stayed coarse), and soon after a
    /// walk (the eye crept on for 2.6 s after the key was let go). A key
    /// ends the rest, and so does the world changing under it (`stir`).
    #[test]
    fn standing_it_comes_to_rest() {
        let v: serde_json::Value = serde_json::from_slice(&std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/saves/sunbeams.json")).unwrap()).unwrap();
        let sc = Scene::from_value(&v, &mut TerrainCache::default()).unwrap();
        let s = Settings::default();
        let dt = 1.0 / 60.0;
        let step = |g: &mut Game, input: Input| {
            let cam = camera(g.eye(), 0.647);
            crate::render::view_query(&sc, &cam, &s, |ctx, regs| g.step(&mut Probe::new(ctx, regs), (0.647, 0.19), &input, dt, G, None));
        };
        // (when its eye last moved, in seconds of 60 Hz frames: `walk`
        // seconds of W first, then nothing)
        let last_moved = |from: D3, walk: f64| {
            let mut g = spawn(&sc, from);
            let (mut eye, mut last) = (g.eye(), 0.0);
            for k in 0..600 {
                let t = k as f64 * dt;
                step(&mut g, if t < walk { Input { forward: 1.0, ..IDLE } } else { IDLE });
                if g.eye() != eye {
                    (eye, last) = (g.eye(), t + dt);
                }
            }
            assert!(g.resting && g.grounded, "it should be standing, at rest");
            (last, g)
        };
        // (beside the sponge: it falls a few centimetres onto it)
        let (last, mut g) = last_moved([-0.47953152402492094, 3.965069025767366, -9.466911602448818], 0.0);
        assert!(g.height < 0.5 && g.feet[1] > 3.0, "on the sponge, small: {} tall at {:?}", g.height, g.feet);
        assert!(last < 1.5, "standing on the sponge, the eye still moved at {last:.2} s");
        // (the world changes under it: it is not held any more, and finds
        // its rest again; a key moves it at once)
        g.stir();
        assert!(!g.resting);
        for _ in 0..60 {
            step(&mut g, IDLE);
        }
        assert!(g.resting);
        let eye = g.eye();
        step(&mut g, Input { forward: 1.0, ..IDLE });
        assert!(!g.resting && g.eye() != eye, "a key should move it");
        // (on the floor, from the scene's own camera: a second's walk)
        let (last, g) = last_moved([4.0, 1.6, -2.5], 1.0);
        assert!(g.feet[1] < 0.01 && (1.0..1.8).contains(&last), "after a second's walk, the eye last moved at {last:.2} s");
    }

    /// On every fractal there is (their distances are estimates, some of
    /// them rough), dropped from three places and left alone, the walker
    /// ends one of two ways: at rest, its eye not moving again whatever
    /// size the view is drawn at (a moving view has fewer pixels than a
    /// still one, and the fractals' detail follows them); or really going
    /// somewhere (falling, sliding: more than `REST_BALL` in the last third
    /// of a second). None stays where it is and trembles.
    #[test]
    fn on_every_fractal_it_rests_or_goes_somewhere() {
        let s = Settings::default();
        let dt = 1.0 / 60.0;
        let (mut rested, mut going) = (0, 0);
        for sh in crate::ui::schema::shapes().iter().filter(|sh| sh.category.starts_with("Fractals")) {
            let node: serde_json::Value = serde_json::from_str(sh.new).unwrap();
            let v = serde_json::json!({ "objects": [node, { "type": "plane", "offset": -3.0 }] });
            let sc = Scene::from_value(&v, &mut TerrainCache::default()).unwrap();
            for from in [[0.05, 2.5, 0.03], [0.4, 2.5, -0.3], [-0.2, 0.6, 0.5]] {
                let mut g = spawn(&sc, from);
                let mut trail = std::collections::VecDeque::new();
                let mut rest_eye = None;
                for k in 0..900 {
                    // (the view's pixels, as it goes still and moves again)
                    let mut cam = crate::camera::Camera::new(crate::math::Vec3::ZERO, 0.647, 0.0, 60.0);
                    cam.set_exact(g.eye());
                    if (k / 150) % 2 == 1 { cam.setup(1096, 907) } else { cam.setup(219, 181) };
                    crate::render::view_query(&sc, &cam, &s, |ctx, regs| g.step(&mut Probe::new(ctx, regs), (0.647, 0.19), &IDLE, dt, G, None));
                    if g.resting {
                        let at = *rest_eye.get_or_insert(g.eye());
                        assert!(g.eye() == at, "{} from {from:?}: at rest, the eye moved at step {k}", sh.ty);
                    } else {
                        assert!(rest_eye.is_none(), "{} from {from:?}: its rest ended by itself at step {k}", sh.ty);
                    }
                    trail.push_back(g.eye());
                    if trail.len() > 20 {
                        trail.pop_front();
                    }
                }
                if g.resting {
                    rested += 1;
                } else {
                    going += 1;
                    let far = len(sub(g.eye(), trail[0])) / g.height;
                    assert!(far >= REST_BALL, "{} from {from:?}: not at rest after 15 s, and {far:.1e} of its height from where it was a third of a second ago", sh.ty);
                }
            }
        }
        assert!(rested > 150, "{rested} at rest, {going} still going somewhere");
    }

    /// The middle button's new floor: from the ground onto a wall (it turns
    /// and lands where it aimed, its up the wall's normal), walking up the
    /// wall, and back down onto the ground (the world's frame again).
    #[test]
    fn a_wall_becomes_the_floor_and_back() {
        let sc = scene(serde_json::json!([
            { "type": "plane" },
            { "type": "box", "size": [10, 6, 0.4], "position": [0, 3, -3] }
        ]));
        let mut g = spawn(&sc, [0.0, 1.656, 0.0]);
        run(&sc, &mut g, 0.0, IDLE, 0.5);
        g.new_floor([0.5, 2.0, -2.8], [0.0, 0.0, 1.0], G);
        run(&sc, &mut g, 0.0, IDLE, 0.3);
        let up = g.up();
        assert!(!g.grounded && up[1] > 0.1 && up[2] > 0.1, "it should be turning in the air: up {up:?}");
        run(&sc, &mut g, 0.0, IDLE, 2.5);
        let (f, up) = (g.feet_world(), g.up());
        assert!(len(sub(f, [0.5, 2.0, -2.8])) < 0.1, "should land where it aimed: {f:?}");
        assert!(len(sub(up, [0.0, 0.0, 1.0])) < 1e-6 && g.grounded, "should stand on the wall: up {up:?}, grounded {}", g.grounded);
        // (its forward, yaw 0, is up the wall: the turn was about x)
        run(&sc, &mut g, 0.0, Input { forward: 1.0, ..IDLE }, 1.0);
        let f = g.feet_world();
        assert!(f[1] > 3.0 && (f[2] + 2.8).abs() < 0.05 && g.grounded, "should walk up the wall: {f:?}");
        g.new_floor([0.0, 0.0, 1.0], [0.0, 1.0, 0.0], G);
        run(&sc, &mut g, 0.0, IDLE, 4.0);
        let f = g.feet_world();
        assert!(g.frame.is_none() && g.grounded && len(sub(f, [0.0, 0.0, 1.0])) < 0.1, "should be back on the ground: {f:?}, frame {:?}", g.frame);
    }

    /// A normal that faces away from the eye (a sheet or a plane seen from
    /// behind, a fractal's thin wall): the new floor is still the side it
    /// was aimed from, and it falls onto it.
    #[test]
    fn the_floor_is_the_side_aimed_from() {
        let sc = scene(serde_json::json!([
            { "type": "plane" },
            { "type": "box", "size": [10, 6, 0.4], "position": [0, 3, -3] }
        ]));
        let mut g = spawn(&sc, [0.0, 1.656, 0.0]);
        run(&sc, &mut g, 0.0, IDLE, 0.5);
        g.new_floor([0.5, 2.0, -2.8], [0.0, 0.0, -1.0], G);
        run(&sc, &mut g, 0.0, IDLE, 2.8);
        let (f, up) = (g.feet_world(), g.up());
        assert!(len(sub(f, [0.5, 2.0, -2.8])) < 0.1, "should land where it aimed: {f:?}");
        assert!(len(sub(up, [0.0, 0.0, 1.0])) < 1e-6 && g.grounded, "should stand on the wall's near side: up {up:?}, grounded {}", g.grounded);
    }

    /// The look kept through a turn: what it looked at in one frame, it
    /// looks at in the other, level there.
    #[test]
    fn the_look_carries_through_a_turn() {
        let tilt = Some(rotation([1.0, 0.0, 0.0], 0.5 * std::f64::consts::PI));
        let look = |m: Option<M3>, (y, p): (f32, f32)| {
            let (sy, cy, sp, cp) = ((y as f64).sin(), (y as f64).cos(), (p as f64).sin(), (p as f64).cos());
            turn(m.unwrap_or(IDENTITY), [-sy * cp, sp, -cy * cp])
        };
        for from in [(0.3f32, 0.2f32), (2.0, -0.7), (-1.0, 0.0)] {
            let to = carry_look(None, tilt, from);
            assert!(len(sub(look(None, from), look(tilt, to))) < 1e-5, "{from:?} -> {to:?}");
            let back = carry_look(tilt, None, to);
            assert!(len(sub(look(None, from), look(None, back))) < 1e-5, "{to:?} -> {back:?}");
        }
    }

    /// On a floor in front of a wall: it stands a person's height with its
    /// eye where the camera was, walks to the wall and stops, rockets up,
    /// and shrinks with its feet on the floor.
    #[test]
    fn walks_stops_flies_and_shrinks() {
        let sc = scene(serde_json::json!([
            { "type": "plane" },
            { "type": "box", "size": [10, 4, 0.4], "position": [0, 2, -3] }
        ]));
        let eye = [0.0, 1.656, 0.0];
        let mut g = spawn(&sc, eye);
        assert!((g.height - 1.8).abs() < 0.01, "height {}", g.height);
        assert!(sub(g.eye(), eye).iter().all(|c| c.abs() < 1e-9), "the eye moved: {:?}", g.eye());
        run(&sc, &mut g, 0.0, IDLE, 0.5);
        assert!(g.grounded && g.feet[1].abs() < 0.01, "not standing: {:?}", g.feet);
        run(&sc, &mut g, 0.0, Input { forward: 1.0, ..IDLE }, 3.0);
        let face = -2.8 + RADIUS * g.height;
        assert!(g.feet[2] > face - 0.02 && g.feet[2] < face + 0.3, "should stop at the wall: z {}", g.feet[2]);
        run(&sc, &mut g, 0.0, Input { jet: true, ..IDLE }, 0.8);
        assert!(g.feet[1] < 0.01 && g.power > 0.3, "it should still be building up: y {}, power {}", g.feet[1], g.power);
        run(&sc, &mut g, 0.0, Input { jet: true, ..IDLE }, 1.7);
        assert!(g.feet[1] > 1.0, "the rocket should lift it: y {}", g.feet[1]);
        run(&sc, &mut g, 0.0, IDLE, 4.0);
        assert!(g.grounded, "should land");
        let before = g.eye()[1];
        run(&sc, &mut g, 0.0, Input { grow: -1.0, ..IDLE }, 2.0);
        assert!((g.height - 1.8 / 6.25).abs() < 0.02, "height {}", g.height);
        assert!(g.feet[1].abs() < 0.01 && g.eye()[1] < before * 0.3, "feet {:?}, eye {}", g.feet, g.eye()[1]);
    }

    /// In deep water it floats chest deep with the eyes out, still after a
    /// few seconds; it swims where the keys say, and swimming into a ledge
    /// half a metre out of the water climbs out onto it. In water shallower
    /// than that it wades, standing.
    #[test]
    fn floats_swims_and_climbs_out() {
        let sc = scene(serde_json::json!([
            { "type": "water" },
            { "type": "box", "size": [4, 3, 4], "position": [0, -1, -6] }
        ]));
        let calm = |_: f64, _: f64| 0.0;
        let mut g = spawn(&sc, [0.0, 1.0, 0.0]);
        run_in(&sc, &mut g, (0.0, 0.0), IDLE, 8.0, G, Some(&calm));
        let under = -g.feet[1] / g.height;
        assert!((under - FLOAT).abs() < 0.03, "should float {FLOAT} under: {under}");
        assert!(g.eye()[1] > 0.1 && len(g.vel) < 0.05, "eye {}, speed {}", g.eye()[1], len(g.vel));
        // two seconds' swim toward the ledge (its face at z -4)
        run_in(&sc, &mut g, (0.0, 0.0), Input { forward: 1.0, ..IDLE }, 2.0, G, Some(&calm));
        assert!(g.feet[2] < -1.8 && g.feet[2] > -3.0, "should swim about 2.4 m: z {}", g.feet[2]);
        run_in(&sc, &mut g, (0.0, 0.0), Input { forward: 1.0, ..IDLE }, 3.0, G, Some(&calm));
        run_in(&sc, &mut g, (0.0, 0.0), IDLE, 1.0, G, Some(&calm));
        assert!(g.grounded && (g.feet[1] - 0.5).abs() < 0.05 && g.feet[2] < -4.0, "should be out on the ledge: {:?}", g.feet);
        // wading: the floor 0.5 m under the water
        let shallow = scene(serde_json::json!([{ "type": "plane", "offset": -0.5 }]));
        let mut g = spawn(&shallow, [0.0, 1.0, 0.0]);
        run_in(&shallow, &mut g, (0.0, 0.0), Input { forward: 1.0, ..IDLE }, 2.0, G, Some(&calm));
        assert!(g.grounded && (g.feet[1] + 0.5).abs() < 0.02, "should wade: {:?}", g.feet);
    }

    /// On the bottom of deep water it stays on the bottom and walks it (the
    /// water does not lift it off). Floating, Space looking down dives: it
    /// goes under and stays there, neither sinking nor rising, while the
    /// keys ask nothing; swimming up it comes out and floats again.
    #[test]
    fn walks_the_bottom_and_dives() {
        let calm = |_: f64, _: f64| 0.0;
        let deep = scene(serde_json::json!([{ "type": "water" }, { "type": "plane", "offset": -3.0 }]));
        let mut g = spawn(&deep, [0.0, -3.0 + EYE * HUMAN, 0.0]);
        run_in(&deep, &mut g, (0.0, 0.0), IDLE, 2.0, G, Some(&calm));
        assert!(g.grounded && (g.feet[1] + 3.0).abs() < 0.02 && !g.diving, "should stand on the bottom: {:?}", g.feet);
        run_in(&deep, &mut g, (0.0, 0.0), Input { forward: 1.0, ..IDLE }, 2.0, G, Some(&calm));
        assert!(g.grounded && g.feet[2] < -1.5, "should walk the bottom: {:?}", g.feet);

        let sc = scene(serde_json::json!([{ "type": "water" }]));
        let mut g = spawn(&sc, [0.0, 1.0, 0.0]);
        run_in(&sc, &mut g, (0.0, 0.0), IDLE, 6.0, G, Some(&calm));
        assert!(!g.diving && (g.wet - FLOAT).abs() < 0.03, "should float: wet {}", g.wet);
        let down = (0.0, -0.6);
        run_in(&sc, &mut g, down, Input { jump: true, ..IDLE }, 1.0 / 60.0, G, Some(&calm));
        run_in(&sc, &mut g, down, IDLE, 2.0, G, Some(&calm));
        let y = g.eye()[1];
        assert!(g.diving && y < -0.3, "should be under: eye {y}");
        run_in(&sc, &mut g, down, IDLE, 3.0, G, Some(&calm));
        assert!(g.diving && (g.eye()[1] - y).abs() < 0.05, "should hold its depth: {} then {}", y, g.eye()[1]);
        run_in(&sc, &mut g, (0.0, 0.8), Input { forward: 1.0, ..IDLE }, 4.0, G, Some(&calm));
        run_in(&sc, &mut g, (0.0, 0.0), IDLE, 4.0, G, Some(&calm));
        assert!(!g.diving && (g.wet - FLOAT).abs() < 0.05, "should be floating again: wet {}, diving {}", g.wet, g.diving);
    }

    /// Swimming into a cliff too high to climb, it tries once and floats
    /// there (it climbed, fell back and climbed again for ever). Shrunk in
    /// mid-flight, its speed shrinks with it: it does not shoot off.
    #[test]
    fn one_scramble_and_shrinking_in_flight() {
        let sc = scene(serde_json::json!([
            { "type": "water" },
            { "type": "box", "size": [8, 8, 4], "position": [0, -1, -6] }
        ]));
        let calm = |_: f64, _: f64| 0.0;
        let mut g = spawn(&sc, [0.0, 1.0, 0.0]);
        run_in(&sc, &mut g, (0.0, 0.0), IDLE, 6.0, G, Some(&calm));
        let (mut climbs, mut was_up) = (0, false);
        for _ in 0..600 {
            run_in(&sc, &mut g, (0.0, 0.0), Input { forward: 1.0, ..IDLE }, 1.0 / 60.0, G, Some(&calm));
            let up = g.feet[1] > -0.8;
            if up && !was_up {
                climbs += 1;
            }
            was_up = up;
        }
        assert!(climbs <= 1, "climbed {climbs} times");
        assert!(g.feet[1] < -1.0 && !g.grounded, "should float at the cliff: {:?}", g.feet);

        let sc = scene(serde_json::json!([{ "type": "plane" }]));
        let mut g = spawn(&sc, [0.0, 1.656, 0.0]);
        run(&sc, &mut g, 0.0, Input { jet: true, forward: 1.0, ..IDLE }, 2.5);
        run(&sc, &mut g, 0.0, Input { grow: -1.0, fast: true, ..IDLE }, 3.0);
        let speed = len(g.vel) / g.height;
        assert!(speed < 20.0, "{speed} heights a second at {} m", g.height);
    }

    /// A jump is a person's push: a metre on Earth, six times as high on
    /// the Moon. The rocket leans with the look: looking down it carries
    /// the walker forward, looking up back, never further than at LEAN.
    #[test]
    fn jumps_with_gravity_and_leans_the_rocket() {
        let sc = scene(serde_json::json!([{ "type": "plane" }]));
        for (gravity, want) in [(G, 1.0), (1.62, G / 1.62)] {
            let mut g = spawn(&sc, [0.0, 1.656, 0.0]);
            run_at(&sc, &mut g, (0.0, 0.0), IDLE, 0.2, gravity);
            run_at(&sc, &mut g, (0.0, 0.0), Input { jump: true, ..IDLE }, 1.0 / 60.0, gravity);
            let mut top = 0.0f64;
            for _ in 0..1500 {
                run_at(&sc, &mut g, (0.0, 0.0), IDLE, 1.0 / 60.0, gravity);
                top = top.max(g.feet[1]);
            }
            assert!((top - want).abs() < 0.08 * want, "jumped {top} m under {gravity} m/s² (want {want})");
            assert!(g.grounded, "should land again");
        }
        let fly = |pitch: f64| {
            let mut g = spawn(&sc, [0.0, 1.656, 0.0]);
            run_at(&sc, &mut g, (0.0, pitch.to_radians() as f32), Input { jet: true, ..IDLE }, 3.0, G);
            g.feet[2]
        };
        let (level, down20, down40, down80, up20) = (fly(0.0), fly(-20.0), fly(-40.0), fly(-80.0), fly(20.0));
        assert!(level.abs() < 1e-6, "level should go straight up: z {level}");
        assert!(down20 < -1.0 && down40 < down20, "looking down should carry it forward: {down20}, {down40}");
        assert!((down80 - down40).abs() < 1e-6, "past LEAN it should lean no further: {down80} vs {down40}");
        assert!(up20 > 1.0, "looking up should carry it back: {up20}");
    }

    /// A jump with a direction held leaps that way, from a standstill too
    /// (W and Space at once): forward, back, to either side; without one it
    /// comes down where it went up.
    #[test]
    fn leaps_the_way_the_keys_point() {
        let sc = scene(serde_json::json!([{ "type": "plane" }]));
        // where a jump from standing lands, with `forward` and `right` held
        let leap = |forward: f64, right: f64| {
            let mut g = spawn(&sc, [0.0, 1.656, 0.0]);
            run(&sc, &mut g, 0.0, IDLE, 0.2);
            let held = Input { forward, right, ..IDLE };
            run(&sc, &mut g, 0.0, Input { jump: true, ..held }, 1.0 / 60.0);
            let mut frames = 0;
            while !g.grounded && frames < 300 {
                run(&sc, &mut g, 0.0, held, 1.0 / 60.0);
                frames += 1;
            }
            assert!(g.grounded, "should land");
            [g.feet[0], g.feet[2]]
        };
        let still = leap(0.0, 0.0);
        assert!(still[0].abs() < 1e-6 && still[1].abs() < 1e-6, "a jump with no direction should come straight down: {still:?}");
        // (looking along -z: forward is -z, right is +x)
        let ahead = leap(1.0, 0.0);
        assert!(ahead[1] < -3.0 && ahead[0].abs() < 1e-6, "W should leap forward: {ahead:?}");
        let back = leap(-1.0, 0.0);
        assert!(back[1] > 3.0, "S should leap back: {back:?}");
        let side = leap(0.0, 1.0);
        assert!(side[0] > 3.0 && side[1].abs() < 1e-6, "D should leap right: {side:?}");
    }

    /// Under a low ceiling it does not grow past it.
    #[test]
    fn grows_only_where_it_fits() {
        let sc = scene(serde_json::json!([
            { "type": "plane" },
            { "type": "box", "size": [10, 1, 10], "position": [0, 3.0, 0] }
        ]));
        let mut g = spawn(&sc, [0.0, 1.656, 0.0]);
        run(&sc, &mut g, 0.0, IDLE, 0.3);
        run(&sc, &mut g, 0.0, Input { grow: 1.0, ..IDLE }, 2.0);
        assert!(g.feet[1] + g.height <= 2.5 + 0.01, "grew into the ceiling: {} tall", g.height);
        assert!(g.height > 2.0, "should grow up to it: {} tall", g.height);
    }

    /// Falling fast onto a thin floor, and running at a thin wall, it goes
    /// through neither.
    #[test]
    fn does_not_tunnel() {
        let sc = scene(serde_json::json!([
            { "type": "box", "size": [20, 0.02, 20], "position": [0, 1, 0] },
            { "type": "box", "size": [20, 4, 0.02], "position": [0, 3, -4] }
        ]));
        let mut g = spawn(&sc, [0.0, 400.0, 0.0]);
        g.vel = [0.0, -FALL * g.height / HUMAN, 0.0];
        run(&sc, &mut g, 0.0, IDLE, 12.0);
        assert!(g.grounded && (g.feet[1] - 1.01).abs() < 0.02, "fell through: {:?}", g.feet);
        run(&sc, &mut g, 0.0, Input { forward: 1.0, run: true, ..IDLE }, 3.0);
        assert!(g.feet[2] > -4.0, "ran through the wall: {:?}", g.feet);
    }

    /// Steps up onto a ledge lower than STEP, not onto a higher one.
    #[test]
    fn steps_up_ledges() {
        let sc = scene(serde_json::json!([
            { "type": "plane" },
            { "type": "box", "size": [10, 0.4, 4], "position": [0, 0.2, -4] },
            { "type": "box", "size": [10, 1.5, 4], "position": [0, 0.75, -8] }
        ]));
        let mut g = spawn(&sc, [0.0, 1.656, 0.0]);
        for i in 0..40 {
            run(&sc, &mut g, 0.0, Input { forward: 1.0, ..IDLE }, 0.1);
            if std::env::var_os("GAME_DEBUG").is_some() {
                eprintln!("{i}: feet {:.4?} vel {:.4?} grounded {}", g.feet, g.vel, g.grounded);
            }
        }
        assert!((g.feet[1] - 0.4).abs() < 0.02, "should be up the 40 cm step: {:?}", g.feet);
        assert!(g.feet[2] > -6.0 + RADIUS * g.height - 0.05, "climbed the 1.5 m wall: {:?}", g.feet);
    }

    /// A hole in a floor is a hole, however little the cutter sticks out of
    /// it: the walker stood on the air over it.
    #[test]
    fn it_falls_through_a_hole_in_a_floor() {
        for tall in [0.16, 1.0, 5.0] {
            let sc = scene(serde_json::json!([
                { "type": "plane" },
                { "type": "difference", "position": [0, 3, 0], "children": [{ "type": "box", "size": [8, 0.14, 8] }, { "type": "box", "size": [2, tall, 2] }] }
            ]));
            let mut g = spawn(&sc, [0.0, 4.75, 3.0]);
            assert!((g.feet[1] - 3.07).abs() < 0.05, "not on the floor: {:?}", g.feet);
            for _ in 0..40 {
                run(&sc, &mut g, 0.0, Input { forward: 1.0, ..IDLE }, 0.1);
                if g.feet[2] < 0.3 {
                    break;
                }
            }
            run(&sc, &mut g, 0.0, IDLE, 1.5);
            assert!(g.feet[1] < 0.05, "a cutter {tall} m tall: it stands at {:?}", g.feet);
        }
    }

    /// Frames of a walk: feet, eye height and speed across, at each.
    fn frames(sc: &Scene, g: &mut Game, yaw: f32, input: Input, n: usize, hz: f64) -> Vec<(D3, f64, f64, bool)> {
        let s = Settings::default();
        (0..n)
            .map(|_| {
                let from = g.feet;
                let cam = camera(g.eye(), yaw);
                crate::render::view_query(sc, &cam, &s, |ctx, regs| g.step(&mut Probe::new(ctx, regs), (yaw, 0.0), &input, 1.0 / hz, G, None));
                (g.feet, g.eye()[1], (g.feet[0] - from[0]).hypot(g.feet[2] - from[2]) * hz, g.grounded)
            })
            .collect()
    }

    /// `n` steps of 17 cm, 28 cm deep, up from z -2 to a landing.
    fn stairs(n: usize) -> Scene {
        let mut all = vec![serde_json::json!({ "type": "plane" })];
        for k in 0..n {
            let top = 0.17 * (k + 1) as f64;
            all.push(serde_json::json!({ "type": "box", "size": [4, top, 0.28], "position": [0, 0.5 * top, -2.14 - 0.28 * k as f64] }));
        }
        let top = 0.17 * n as f64;
        all.push(serde_json::json!({ "type": "box", "size": [4, top, 6], "position": [0, 0.5 * top, -5.0 - 0.28 * n as f64] }));
        scene(serde_json::Value::Array(all))
    }

    /// Up a flight of stairs it walks as fast as on the flat, on its feet,
    /// and its eye goes up in one smooth climb: no frame of it stops at a
    /// step, and the eye never jerks. At any frame rate.
    #[test]
    fn stairs_are_climbed_smoothly() {
        let sc = stairs(12);
        for (run_, hz) in [(false, 60.0), (true, 60.0), (false, 144.0), (false, 25.0)] {
            let mut g = spawn(&sc, [0.0, 1.656, 0.0]);
            let go = Input { forward: 1.0, run: run_, ..IDLE };
            let speed = if run_ { RUN } else { WALK };
            let t = 5.4 / speed + 1.0;
            let w = frames(&sc, &mut g, 0.0, go, (t * hz) as usize, hz);
            // (while it is on the stairs)
            let on: Vec<usize> = (0..w.len()).filter(|i| w[*i].0[2] < -1.8 && w[*i].0[2] > -5.3).collect();
            let slowest = on.iter().map(|i| w[*i].2).fold(f64::INFINITY, f64::min);
            let air = on.iter().filter(|i| !w[**i].3).count();
            let rise: Vec<f64> = w.windows(2).map(|p| (p[1].1 - p[0].1) * hz).collect();
            let jerk = rise.windows(2).map(|p| (p[1] - p[0]).abs()).fold(0.0, f64::max);
            eprintln!("run {run_}, {hz} Hz: slowest {slowest:.2} m/s, {air} of {} frames in the air, the eye's speed changes by {jerk:.2} m/s in a frame at most", on.len());
            assert!((g.feet[1] - 2.04).abs() < 0.02 && g.eye()[1] - g.feet[1] > 0.9 * EYE * 1.8, "should be at the top: {:?}", g.feet);
            assert!(slowest > 0.8 * speed && air == 0, "slowest {slowest}, {air} in the air");
            assert!(jerk < if run_ { 2.5 } else { 1.4 } * (60.0f64 / hz).max(1.0), "the eye jerks by {jerk} m/s");
            // (over the top it comes to its place from a little above)
            let least = rise.iter().copied().fold(f64::INFINITY, f64::min);
            assert!(least > -0.2, "the eye goes down at {least:.2} m/s on the way up");
        }
    }

    /// Aslant too, and beside a wall; not up a slope too steep to stand on,
    /// nor onto a shelf there is no room on.
    #[test]
    fn it_steps_up_only_where_it_can_stand() {
        let sc = stairs(12);
        for yaw in [0.6f32, -0.9] {
            let mut g = spawn(&sc, [0.0, 1.656, 0.0]);
            run(&sc, &mut g, 0.0, Input { forward: 1.0, ..IDLE }, 0.6);
            run(&sc, &mut g, yaw, Input { forward: 1.0, ..IDLE }, 1.0);
            assert!(g.feet[1] > 0.4, "at {yaw} to them it should climb: {:?}", g.feet);
        }
        let up = |objects: serde_json::Value| {
            let sc = scene(objects);
            let mut g = spawn(&sc, [0.0, 1.656, 0.0]);
            run(&sc, &mut g, 0.0, Input { forward: 1.0, ..IDLE }, 3.0);
            g.feet
        };
        let steep = |angle: f64| up(serde_json::json!([{ "type": "plane" }, { "type": "box", "size": [8, 6, 12], "position": [0, -1.0, -8.0], "rotation": [angle, 0, 0] }]));
        assert!(steep(62.0)[1] < 0.3, "up a slope of 62 degrees: {:?}", steep(62.0));
        let shelf = |over: f64| up(serde_json::json!([{ "type": "plane" }, { "type": "box", "size": [6, 0.4, 6], "position": [0, 0.2, -5] }, { "type": "box", "size": [6, 1, 6], "position": [0, 0.4 + over + 0.5, -5] }]));
        assert!(shelf(1.5)[1] < 0.02 && shelf(2.0)[1] > 0.38, "{:?} {:?}", shelf(1.5), shelf(2.0));
    }

    /// Down them too: it keeps its speed, and the eye goes down without
    /// stopping at every step.
    #[test]
    fn stairs_are_walked_down_smoothly() {
        let sc = stairs(12);
        let mut g = spawn(&sc, [0.0, 2.04 + 1.656, -6.5]);
        run(&sc, &mut g, std::f32::consts::PI, IDLE, 0.5);
        let w = frames(&sc, &mut g, std::f32::consts::PI, Input { forward: 1.0, ..IDLE }, 180, 60.0);
        let on: Vec<usize> = (1..w.len()).filter(|i| w[*i].0[2] > -5.0 && w[*i].0[2] < -2.4).collect();
        let slowest = on.iter().map(|i| w[*i].2).fold(f64::INFINITY, f64::min);
        let up = on.iter().map(|i| w[*i].1 - w[*i - 1].1).fold(f64::NEG_INFINITY, f64::max) * 60.0;
        eprintln!("down: slowest {slowest:.2} m/s, the eye rises at {up:.2} m/s at most");
        let air = on.iter().filter(|i| !w[**i].3).count();
        let rise: Vec<f64> = on.iter().map(|i| (w[*i].1 - w[*i - 1].1) * 60.0).collect();
        let jerk = rise.windows(2).map(|p| (p[1] - p[0]).abs()).fold(0.0, f64::max);
        eprintln!("  {air} of {} frames in the air, the eye's speed changes by {jerk:.2} m/s in a frame at most", on.len());
        assert!(g.feet[1] < 0.02 && slowest > 0.8 * WALK && up < 0.35, "slowest {slowest}, up {up}, at {:?}", g.feet);
        assert!(air == 0 && jerk < 1.4, "{air} in the air, jerk {jerk}");
        // (off a ledge as high as it steps, too)
        let sc = scene(serde_json::json!([{ "type": "plane" }, { "type": "box", "size": [6, 0.5, 6], "position": [0, 0.25, 0] }]));
        let mut g = spawn(&sc, [0.0, 0.5 + 1.656, -2.0]);
        run(&sc, &mut g, 0.0, IDLE, 0.3);
        let w = frames(&sc, &mut g, 0.0, Input { forward: 1.0, ..IDLE }, 90, 60.0);
        let rise: Vec<f64> = w.windows(2).map(|p| (p[1].1 - p[0].1) * 60.0).collect();
        let jerk = rise.windows(2).map(|p| (p[1] - p[0]).abs()).fold(0.0, f64::max);
        eprintln!("  down a 50 cm ledge: the eye's speed changes by {jerk:.2} m/s in a frame at most");
        assert!(g.feet[1] < 0.02 && w.iter().all(|f| f.3) && jerk < 2.0, "at {:?}, jerk {jerk}", g.feet);
        // (off something higher than a step it falls)
        let sc = scene(serde_json::json!([{ "type": "plane" }, { "type": "box", "size": [6, 1.0, 6], "position": [0, 0.5, 0] }]));
        let mut g = spawn(&sc, [0.0, 1.0 + 1.656, -2.0]);
        run(&sc, &mut g, 0.0, IDLE, 0.3);
        let w = frames(&sc, &mut g, 0.0, Input { forward: 1.0, ..IDLE }, 120, 60.0);
        assert!((15..40).contains(&w.iter().filter(|f| !f.3).count()) && g.feet[1] < 0.02);
    }

    /// After a step the eye is where it belongs within 0.8 s, to the
    /// last bit, and is never outside the body or in what it stands under;
    /// on a slope and on the flat it is there all the time.
    #[test]
    fn the_eye_comes_after_a_step() {
        for s in [1.0, 0.7] {
            let sc = scene(serde_json::json!([{ "type": "plane" }, { "type": "box", "size": [10, 0.5 * s, 8], "position": [0, 0.25 * s, -6] }]));
            let mut g = spawn(&sc, [0.0, 1.656 * s, 0.0]);
            let tall = g.height;
            let w = frames(&sc, &mut g, 0.0, Input { forward: 1.0, ..IDLE }, 150, 60.0);
            let up = w.iter().position(|f| f.0[1] > 0.3 * s).expect("stepped up");
            let off = |f: &(D3, f64, f64, bool)| f.1 - f.0[1] - EYE * tall;
            assert!(off(&w[up]) < -0.25 * s && w[up - 1].1 <= w[up].1 && w[up].1 - w[up - 1].1 < 0.1 * s, "the eye jumped: {} then {}", w[up - 1].1, w[up].1);
            assert!(w.iter().all(|f| off(f) > -EYE_BEHIND * tall - 1e-9 && off(f) < 0.06 * tall + 1e-9));
            // (it is over the edge within a sixth of a second)
            let there = w.iter().rposition(|f| off(f).abs() > 1e-12).unwrap() + 1 - up;
            eprintln!("{tall:.2} m tall: the eye is in its place {:.2} s after stepping up", there as f64 / 60.0);
            assert!(w[up + 48..].iter().all(|f| off(f).abs() < 1e-12), "still {} off after 0.8 s", off(&w[up + 48]));
        }
        let sc = scene(serde_json::json!([{ "type": "plane" }, { "type": "box", "size": [6, 4, 20], "position": [0, 1.9, -11.4], "rotation": [25, 0, 0] }]));
        let mut g = spawn(&sc, [0.0, 1.656, 0.0]);
        let w = frames(&sc, &mut g, 0.0, Input { forward: 1.0, ..IDLE }, 180, 60.0);
        let foot = w.iter().position(|f| f.0[1] > 0.02).expect("at the slope");
        for f in w[..foot - 1].iter().chain(&w[foot + 36..]) {
            assert!((f.1 - f.0[1] - EYE * 1.8).abs() < 1e-3, "on a slope the eye lags: {f:?}");
        }
        assert!(g.feet[1] > 1.0, "up the slope: {:?}", g.feet);
    }

    /// Keys down, it is at its speed within a quarter of a second; let go,
    /// it stands still as soon, exactly, at any frame rate and height.
    #[test]
    fn it_starts_and_stops_at_a_definite_moment() {
        let sc = scene(serde_json::json!([{ "type": "plane" }]));
        for tall in [1.8, 0.05, 20.0] {
            for hz in [30.0, 60.0, 144.0] {
                let mut g = spawn(&sc, [0.0, 1.656, 0.0]);
                g = crate::render::view_query(&sc, &camera(g.eye(), 0.0), &Settings::default(), |c, r| Game::stand(&mut Probe::new(c, r), [0.0; 3], tall));
                let s = tall / HUMAN;
                frames(&sc, &mut g, 0.0, Input { forward: 1.0, ..IDLE }, (0.25 * hz) as usize, hz);
                assert!((g.vel[2] + WALK * s).abs() < 1e-9 * s, "{tall} m, {hz} Hz: {} m/s after 0.25 s", g.vel[2] / s);
                let from = g.feet[2];
                frames(&sc, &mut g, 0.0, IDLE, (0.25 * hz) as usize, hz);
                assert_eq!(g.vel[2], 0.0, "{tall} m, {hz} Hz: still moving");
                assert!((from - g.feet[2]) / s < 0.25, "slid {} m", (from - g.feet[2]) / s);
            }
        }
    }

    /// Space a moment before landing jumps on landing, a moment after
    /// walking off an edge jumps as from it; not long before or after, and
    /// not twice for one press, nor again in the air.
    #[test]
    fn a_jump_comes_when_it_was_meant() {
        let flat = scene(serde_json::json!([{ "type": "plane" }]));
        let jump = Input { jump: true, ..IDLE };
        let tick = 1.0 / 60.0;
        // (how many frames a jump takes)
        let mut g = spawn(&flat, [0.0, 1.656, 0.0]);
        run(&flat, &mut g, 0.0, IDLE, 0.2);
        run(&flat, &mut g, 0.0, jump, tick);
        let mut long = 1;
        while !g.grounded {
            run(&flat, &mut g, 0.0, IDLE, tick);
            long += 1;
        }
        let again = |early: usize| {
            let mut g = spawn(&flat, [0.0, 1.656, 0.0]);
            run(&flat, &mut g, 0.0, IDLE, 0.2);
            let (mut jumps, mut was) = (0, true);
            for f in 0..long + 150 {
                run(&flat, &mut g, 0.0, if f == 0 || f == long - early { jump } else { IDLE }, tick);
                jumps += (was && !g.grounded) as usize;
                was = g.grounded;
            }
            jumps
        };
        assert_eq!([1, 3, 6].map(again), [2; 3], "pressed just before landing");
        assert_eq!([12, 25].map(again), [1; 2], "pressed long before landing");
        let ledge = scene(serde_json::json!([{ "type": "plane" }, { "type": "box", "size": [6, 3, 6], "position": [0, 1.5, 0] }]));
        let off = |late: usize, first: bool| {
            let mut g = spawn(&ledge, [0.0, 3.0 + 1.656, -2.0]);
            let go = Input { forward: 1.0, ..IDLE };
            run(&ledge, &mut g, 0.0, IDLE, 0.2);
            if first {
                // (off the edge by jumping: there is no second one in the air)
                run(&ledge, &mut g, 0.0, Input { jump: true, ..go }, tick);
            }
            while g.grounded {
                run(&ledge, &mut g, 0.0, go, tick);
            }
            run(&ledge, &mut g, 0.0, go, (late - 1) as f64 * tick);
            let from = g.feet[1];
            run(&ledge, &mut g, 0.0, Input { jump: true, ..go }, tick);
            let mut top = g.feet[1];
            for _ in 0..40 {
                run(&ledge, &mut g, 0.0, go, tick);
                top = top.max(g.feet[1]);
            }
            top - from
        };
        assert!([1, 3, 5].iter().all(|l| off(*l, false) > 0.7), "just after the edge: {:?}", [1, 3, 5].map(|l| off(l, false)));
        assert!(off(12, false) < 0.01, "long after it: {}", off(12, false));
        assert!(off(40, true) < 0.01, "after a jump: {}", off(40, true));
        // (nor right after a jump: pressed again it goes no higher)
        let twice = |again: usize| {
            let mut g = spawn(&flat, [0.0, 1.656, 0.0]);
            run(&flat, &mut g, 0.0, IDLE, 0.2);
            (0..50).fold(0.0f64, |top, f| {
                run(&flat, &mut g, 0.0, if f == 0 || f == again { jump } else { IDLE }, tick);
                top.max(g.feet[1])
            })
        };
        assert!([1, 2, 3, 5, 8].iter().all(|f| twice(*f) == twice(0)), "a second jump in the air: {:?} m, one jump {}", [1, 2, 3, 5, 8].map(twice), twice(0));
    }

    /// Whether there is something under its feet, whatever it believes.
    fn stands(sc: &Scene, g: &Game) -> bool {
        crate::render::view_query(sc, &camera(g.eye(), 0.0), &Settings::default(), |ctx, regs| ground(&mut Probe::new(ctx, regs), g.feet, g.height))
    }

    /// W tapped at a ledge, however briefly, leaves it standing on that or on
    /// the ground in front, not in the air between them, and moves the eye no
    /// more sharply than a step does; and it goes back down from there, or
    /// along the ledge, on its feet.
    #[test]
    fn a_tap_at_a_ledge_leaves_it_on_something() {
        const GO: Input = Input { forward: 1.0, ..IDLE };
        let mut wrong = Vec::new();
        for high in [0.17, 0.3, 0.4, 0.5, 0.6] {
            let sc = scene(serde_json::json!([{ "type": "plane" }, { "type": "box", "size": [6, high, 6], "position": [0, 0.5 * high, -5] }]));
            // (its front a centimetre from the ledge's face, at z -2)
            let tap = |hz: f64, held: usize| {
                let mut g = spawn(&sc, [0.0, 1.656, -1.63]);
                run(&sc, &mut g, 0.0, IDLE, 0.3);
                let w = frames(&sc, &mut g, 0.0, GO, held, hz);
                (g, w)
            };
            for (hz, held) in [(60.0, 1), (60.0, 2), (60.0, 3), (60.0, 4), (60.0, 8), (30.0, 1), (30.0, 2), (144.0, 3), (144.0, 7)] {
                let (mut g, mut w) = tap(hz, held);
                let name = format!("{high} m, W for {held} frames at {hz} Hz");
                w.extend(frames(&sc, &mut g, 0.0, IDLE, (0.4 * hz) as usize, hz));
                let soon = stands(&sc, &g);
                w.extend(frames(&sc, &mut g, 0.0, IDLE, (1.1 * hz) as usize, hz));
                if !soon || !g.grounded || !stands(&sc, &g) {
                    wrong.push(format!("{name}: in the air, {:.3} up and {:.3} before the ledge", g.feet[1], g.feet[2] + 2.0));
                    continue;
                }
                if !g.resting || (g.eye()[1] - g.feet[1] - EYE * g.height).abs() > 1e-9 {
                    wrong.push(format!("{name}: not at rest at {:?}", g.feet));
                }
                let rise: Vec<f64> = w.windows(2).map(|p| (p[1].1 - p[0].1) * hz).collect();
                let jerk = rise.windows(2).map(|p| (p[1] - p[0]).abs()).fold(0.0, f64::max);
                let across = w.windows(2).map(|p| (p[1].2 - p[0].2).abs()).fold(0.0, f64::max);
                let slow = (60.0f64 / hz).max(1.0);
                if jerk > 1.4 * slow || across > 0.8 * slow {
                    wrong.push(format!("{name}: the eye's speed changes by {jerk:.2} m/s up and {across:.2} across in a frame"));
                }
            }
            for held in [1, 2, 3, 4] {
                // back: down as off any ledge
                let (mut g, _) = tap(60.0, held);
                for _ in 0..60 {
                    run(&sc, &mut g, 0.0, Input { forward: -1.0, ..IDLE }, 1.0 / 60.0);
                    let (y, off) = (g.feet[1], g.feet[2] + 2.0);
                    if off > 0.5 && y > high - 0.05 || off > 1.0 && y > 0.01 {
                        wrong.push(format!("{high} m, W for {held} frames, then S: {y:.3} up, {off:.2} m before the ledge"));
                        break;
                    }
                }
                // along it
                let (mut g, _) = tap(60.0, held);
                for f in 0..60 {
                    run(&sc, &mut g, 0.0, Input { right: 1.0, ..IDLE }, 1.0 / 60.0);
                    if f >= 24 && !(g.grounded && stands(&sc, &g)) {
                        wrong.push(format!("{high} m, W for {held} frames, then D: in the air at {:?}, {f} frames after", g.feet));
                        break;
                    }
                }
            }
        }
        assert!(wrong.is_empty(), "{} wrong:\n{}", wrong.len(), wrong.join("\n"));
    }

    /// Something it cannot stand on is no floor for it because it is close
    /// ahead: off an edge toward a wall it falls, and off a shelf along the
    /// wall of a round shaft. A gap it strides over it does not fall into,
    /// and down stairs it walks to the foot, a wall right behind that or not.
    #[test]
    fn a_wall_ahead_is_no_floor() {
        const GO: Input = Input { forward: 1.0, ..IDLE };
        let mut wrong = Vec::new();
        // a platform 5 m up, its edge at z 0, and a wall beyond
        for gap in [0.8, 0.9, 1.0, 1.2, 3.0] {
            let sc = scene(serde_json::json!([{ "type": "plane" }, { "type": "box", "size": [8, 5, 6], "position": [0, 2.5, 3] }, { "type": "box", "size": [8, 20, 1], "position": [0, 10, -gap - 0.5] }]));
            let mut g = spawn(&sc, [0.0, 5.0 + 1.656, 1.0]);
            let mut on_air = 0;
            for _ in 0..240 {
                run(&sc, &mut g, 0.0, GO, 1.0 / 60.0);
                on_air += (g.grounded && g.feet[2] < -0.25 && g.feet[1] > 0.02) as usize;
            }
            if on_air > 0 {
                wrong.push(format!("a wall {gap} m off: {on_air} frames standing on nothing"));
            }
            assert!(g.grounded && g.feet[1] < 0.02, "a wall {gap} m off: at {:?}", g.feet);
        }
        // a round shaft with a shelf in a quarter of it, 5 m up
        for wide in [1.0, 1.3, 1.6, 3.0] {
            let mut all = vec![serde_json::json!({ "type": "plane" }), serde_json::json!({ "type": "box", "size": [wide + 1.0, 5, wide + 1.0], "position": [0.5 * (wide + 1.0), 2.5, 0.5 * (wide + 1.0)] })];
            for k in 0..48 {
                let a = (7.5 * k as f64).to_radians();
                all.push(serde_json::json!({ "type": "box", "size": [0.14 * (wide + 1.0), 12, 1], "position": [(wide + 0.5) * a.cos(), 6, (wide + 0.5) * a.sin()], "rotation": [0, 90.0 - 7.5 * k as f64, 0] }));
            }
            let sc = scene(serde_json::Value::Array(all));
            let (s, c) = 60f64.to_radians().sin_cos();
            let mut g = spawn(&sc, [(wide - 0.37) * c, 5.0 + 1.656, (wide - 0.37) * s]);
            assert!(g.grounded && (g.feet[1] - 5.0).abs() < 0.01, "should start on the shelf: {:?}", g.feet);
            let mut fell = None;
            for f in 0..240 {
                // (on round along the wall)
                let at = g.feet[2].atan2(g.feet[0]);
                run(&sc, &mut g, (std::f64::consts::PI - at) as f32, GO, 1.0 / 60.0);
                assert!(g.feet[0].hypot(g.feet[2]) < wide, "out of the shaft: {:?}", g.feet);
                if g.feet[1] < 0.02 {
                    fell = Some(f);
                    break;
                }
            }
            if fell.is_none() {
                wrong.push(format!("a shaft of {wide} m: after 4 s it hangs at {:.2?}", g.feet));
            }
        }
        // over a gap between two platforms as high, or nearly
        for (gap, up) in [(0.2, 0.0), (0.4, 0.0), (0.5, 0.0), (0.3, 0.1), (0.3, -0.1)] {
            let sc = scene(serde_json::json!([{ "type": "plane" }, { "type": "box", "size": [8, 5, 6], "position": [0, 2.5, 3] }, { "type": "box", "size": [8, 5, 6], "position": [0, 2.5 + up, -3.0 - gap] }]));
            let mut g = spawn(&sc, [0.0, 5.0 + 1.656, 1.0]);
            run(&sc, &mut g, 0.0, IDLE, 0.2);
            for run_ in [false, true] {
                let w = frames(&sc, &mut g, 0.0, Input { run: run_, ..GO }, 40, 60.0);
                let air = w.iter().filter(|f| !f.3 || f.0[1] < 4.7).count();
                if air > 0 {
                    wrong.push(format!("over a gap of {gap} m, {up} up, run {run_}: {air} frames in the air, at {:.2?}", g.feet));
                }
            }
        }
        // down three steps to a landing with a wall behind it
        for deep in [0.75, 0.9, 1.1, 2.0] {
            let mut all = vec![serde_json::json!({ "type": "plane" }), serde_json::json!({ "type": "box", "size": [4, 4, 1], "position": [0, 2, -deep - 0.5] })];
            for k in 1..=3 {
                all.push(serde_json::json!({ "type": "box", "size": [4, 0.17 * k as f64, 6], "position": [0, 0.085 * k as f64, 3.0 + 0.28 * (k - 1) as f64] }));
            }
            let sc = scene(serde_json::Value::Array(all));
            let mut g = spawn(&sc, [0.0, 0.51 + 1.656, 2.0]);
            run(&sc, &mut g, 0.0, IDLE, 0.2);
            let w = frames(&sc, &mut g, 0.0, GO, 120, 60.0);
            let air = w.iter().filter(|f| !f.3).count();
            if g.feet[1] > 0.01 || air > 0 {
                wrong.push(format!("a landing of {deep} m: ends at {:.2?}, {air} frames in the air", g.feet));
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }

    /// A frame of no time (a recording that draws every frame whole has many
    /// between two of its own) changes nothing about the walker, wherever it
    /// is, and a jump asked for in one comes in the next.
    #[test]
    fn a_frame_of_no_time_changes_nothing() {
        let s = Settings::default();
        let step = |sc: &Scene, g: &mut Game, yaw: f32, input: Input, dt: f64| {
            let cam = camera(g.eye(), yaw);
            crate::render::view_query(sc, &cam, &s, |ctx, regs| g.step(&mut Probe::new(ctx, regs), (yaw, 0.0), &input, dt, G, None));
        };
        let back = std::f32::consts::PI;
        let mut wrong = Vec::new();
        for rise in [0.17, 0.27, 0.3] {
            // (ten steps 28 cm deep, up from z -2)
            let mut all = vec![serde_json::json!({ "type": "plane" })];
            for k in 0..10 {
                let top = rise * (k + 1) as f64;
                let deep = if k == 9 { 6.0 } else { 0.28 };
                all.push(serde_json::json!({ "type": "box", "size": [4, top, deep], "position": [0, 0.5 * top, -2.0 - 0.28 * k as f64 - 0.5 * deep] }));
            }
            let sc = scene(serde_json::Value::Array(all));
            for run_ in [false, true] {
                let walk = |still: usize| {
                    let mut g = spawn(&sc, [0.0, 10.0 * rise + 1.656, -6.0]);
                    let (mut all, mut air) = (Vec::new(), 0);
                    // (down, a jump, and up again)
                    for f in 0..300 {
                        let input = if (20..=280).contains(&f) { Input { forward: 1.0, run: run_, jump: f == 190, ..IDLE } } else { IDLE };
                        let yaw = if f < 200 { back } else { 0.0 };
                        for _ in 0..still {
                            step(&sc, &mut g, yaw, Input { jump: false, ..input }, 0.0);
                        }
                        step(&sc, &mut g, yaw, input, 1.0 / 60.0);
                        air += (f < 190 && g.feet[2] < -2.1 && !g.grounded) as usize;
                        all.push((g.feet, g.eye(), g.vel, g.grounded, g.resting));
                    }
                    (all, air)
                };
                let ((live, air), (slow, more)) = (walk(0), walk(2));
                if (air, more) != (0, 0) {
                    wrong.push(format!("down steps of {rise}, run {run_}: {air} frames in the air, with frames of no time between them {more}"));
                }
                if let Some(f) = live.iter().zip(&slow).position(|(a, b)| a != b) {
                    wrong.push(format!("steps of {rise}, run {run_}: another walk from frame {f} on, {:?} and {:?}", live[f], slow[f]));
                }
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
        let sc = scene(serde_json::json!([{ "type": "plane" }]));
        let mut g = spawn(&sc, [0.0, 1.656, 0.0]);
        run(&sc, &mut g, 0.0, IDLE, 1.0);
        assert!(g.resting);
        let still = (g.feet, g.vel);
        step(&sc, &mut g, 0.0, Input { jump: true, ..IDLE }, 0.0);
        assert_eq!((g.feet, g.vel, g.grounded), (still.0, still.1, true));
        step(&sc, &mut g, 0.0, IDLE, 0.0);
        step(&sc, &mut g, 0.0, IDLE, 1.0 / 60.0);
        assert!(!g.grounded && g.vel[1] > 0.8 * JUMP, "the jump pressed in a frame of no time is lost");
    }

    /// Small steps of the camera add up below what f32 holds at six metres.
    #[test]
    fn camera_keeps_small_steps() {
        let mut c = Camera::default();
        c.set_exact([6.4375, 2.24, -1.48]);
        for _ in 0..1000 {
            c.translate(crate::math::Vec3::new(1e-8, 0.0, 0.0));
        }
        assert!((c.exact()[0] - (6.4375 + 1e-5)).abs() < 1e-10, "{}", c.exact()[0]);
    }

    /// Deep in a Menger sponge a metre from its centre, in a tunnel tens of
    /// micrometres wide (only there at the camera's detail): it stands in it
    /// without the eye moving, overlapping nothing.
    #[test]
    fn fits_in_a_sponge_tunnel() {
        let sc = scene(serde_json::json!([
            { "type": "menger", "iterations": 5, "position": [6.6, 1.5, -2.2], "rotation": [10, 73, 5], "scale": 0.75 }
        ]));
        let s = Settings::default();
        let dist = |p: D3| crate::render::view_query(&sc, &camera(p, 0.0), &s, |ctx, regs| Probe::new(ctx, regs).dist(&[p], 1.0)[0]);
        let normal = |p: D3, eps: f64| crate::render::view_query(&sc, &camera(p, 0.0), &s, |ctx, regs| Probe::new(ctx, regs).normal(p, eps, 1.0));
        // from open space in the sponge, toward a wall until it is ~20 µm away
        let mut eye = [0.0; 3];
        let mut found = false;
        let mut seed = 0x2545f4914f6cdd1du64;
        for _ in 0..200 {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            let u = |k: u32| ((seed >> (k * 20)) & 0xfffff) as f64 / 1048575.0 - 0.5;
            let mut p = [6.6 + u(0) * 1.2, 1.5 + u(1) * 1.2, -2.2 + u(2) * 1.2];
            if dist(p) <= 0.0 {
                continue;
            }
            for _ in 0..40 {
                let d = dist(p);
                if (1e-5..4e-5).contains(&d) {
                    found = true;
                    break;
                }
                p = add(p, scale(normal(p, (d * 0.01).max(1e-9)), -(d - 2e-5)));
            }
            if found {
                eye = p;
                break;
            }
        }
        assert!(found, "no tunnel found");
        let mut g = spawn(&sc, eye);
        assert!(sub(g.eye(), eye).iter().all(|c| c.abs() < 1e-12), "the eye moved: {:?} from {:?}", g.eye(), eye);
        assert!(g.height < 1e-4, "{} tall in a tunnel of 20 µm", g.height);
        run(&sc, &mut g, 0.0, IDLE, 1.0);
        let r = RADIUS * g.height;
        let cam = camera(g.eye(), 0.0);
        let d = crate::render::view_query(&sc, &cam, &s, |ctx, regs| Probe::new(ctx, regs).dist(&centres(g.feet, g.height), 1.0));
        assert!(d[..3].iter().all(|&d| d > 0.9 * r), "overlaps: {:?} (radius {r:e})", &d[..3]);
    }

    /// Get out, for the camera: a metre deep in a block, out through the
    /// nearest face; in the Mandelbulb where a camera was stuck (flown in
    /// through the surface), out of it nearby; with room already, it stays.
    #[test]
    fn camera_gets_out() {
        let s = Settings::default();
        let out = |sc: &Scene, eye: D3, room: f64| crate::render::view_query(sc, &camera(eye, 0.0), &s, |ctx, regs| open_space(&mut Probe::new(ctx, regs), eye, &[[0.0; 3]], room, 1e4 * room));
        let dist = |sc: &Scene, p: D3| crate::render::view_query(sc, &camera(p, 0.0), &s, |ctx, regs| Probe::new(ctx, regs).dist(&[p], 1.0)[0]);
        let block = scene(serde_json::json!([{ "type": "box", "size": [4, 4, 4] }]));
        let p = out(&block, [1.0, 0.0, 0.0], 0.1).expect("no way out of the block");
        assert!(p[0] > 2.099 && len(sub(p, [1.0, 0.0, 0.0])) < 1.15, "out of the block at {p:?}");
        assert_eq!(out(&block, [3.0, 0.5, 0.0], 0.1), Some([3.0, 0.5, 0.0]));
        let bulb = scene(serde_json::json!([
            { "type": "mandelbulb", "power": 8, "iterations": 10, "scale": 1.25, "rotation": [28.7, 20.0, -5.9], "position": [0.213, 2.762, -6.448] }
        ]));
        let stuck = [-0.28012135890030176, 3.468377677295294, -6.244910577893236];
        assert!(dist(&bulb, stuck) < 0.3, "not stuck: {}", dist(&bulb, stuck));
        let p = out(&bulb, stuck, 0.3).expect("no way out of the bulb");
        let moved = len(sub(p, stuck));
        assert!(dist(&bulb, p) >= 0.3 && moved < 1.5, "out of the bulb at {p:?}, {moved} m away, {} from it", dist(&bulb, p));
    }

    /// Get out, for the walker: stuck in the Mandelbulb (no way out for
    /// resolve), out to where its body fits (on top of the bulb), as tall;
    /// there it comes to rest overlapping nothing, with room already.
    #[test]
    fn walker_gets_out() {
        let sc = scene(serde_json::json!([
            { "type": "plane" },
            { "type": "mandelbulb", "power": 8, "iterations": 10, "scale": 1.25, "rotation": [28.7, 20.0, -5.9], "position": [0.213, 2.762, -6.448] }
        ]));
        let s = Settings::default();
        let h = 0.3;
        let feet = [-0.28, 3.47 - EYE * h, -6.24];
        let r = RADIUS * h;
        let body = |g: &Game| crate::render::view_query(&sc, &camera(g.eye(), 0.0), &s, |ctx, regs| Probe::new(ctx, regs).dist(&centres(g.feet, g.height), 1.0));
        let mut g = crate::render::view_query(&sc, &camera(feet, 0.0), &s, |ctx, regs| Game::stand(&mut Probe::new(ctx, regs), feet, h));
        assert!(body(&g)[..3].iter().any(|&d| d < 0.9 * r), "not stuck: {:?}", &body(&g)[..3]);
        let moved = crate::render::view_query(&sc, &camera(g.eye(), 0.0), &s, |ctx, regs| g.get_out(&mut Probe::new(ctx, regs))).expect("no way out");
        assert!(moved > 0.0 && moved < 2.0, "moved {moved} m");
        assert_eq!(g.height, h);
        assert!(body(&g)[..3].iter().all(|&d| d >= 0.98 * r * (1.0 - 1e-6)), "still stuck: {:?} (radius {r})", &body(&g)[..3]);
        run(&sc, &mut g, 0.0, IDLE, 3.0);
        assert!(len(g.vel) < 1e-3 && body(&g)[..3].iter().all(|&d| d > 0.9 * r), "after 3 s: {:?}, moving at {:?}", &body(&g)[..3], g.vel);
        let again = crate::render::view_query(&sc, &camera(g.eye(), 0.0), &s, |ctx, regs| g.get_out(&mut Probe::new(ctx, regs)));
        assert_eq!(again, Some(0.0));
        // into game mode inside the bulb: no room, so it is the least height,
        // stuck; out, still that tall, to the bulb's surface
        let mut g = spawn(&sc, [-0.28, 3.47, -6.24]);
        assert_eq!(g.height, MIN_HEIGHT);
        let moved = crate::render::view_query(&sc, &camera(g.eye(), 0.0), &s, |ctx, regs| g.get_out(&mut Probe::new(ctx, regs))).expect("no way out");
        let r = RADIUS * g.height;
        assert!(moved > 1e-3 && moved < 2.0 && g.height == MIN_HEIGHT, "moved {moved} m, {} tall", g.height);
        assert!(body(&g)[..3].iter().all(|&d| d >= 0.98 * r * (1.0 - 1e-3)), "still stuck: {:?} (radius {r:e})", &body(&g)[..3]);
    }

    /// The harbour (saves/harbour.json) is there to be walked in: from where
    /// it opens the walker goes the round of it (tools/scenes/harbour-walk.json:
    /// the way from place to place, and how high its feet are to be at each),
    /// up every stair and down again, in through the tavern's door, along the
    /// jetty onto a boat, up the lighthouse, into the water and out. Nowhere
    /// does it stick, fall through or end up on the wrong floor.
    /// (RAY_WALK_SCENE=path walks another build of the scene, RAY_WALK_WAY=path
    /// another way, RAY_WALK_DIR=dir
    /// writes the track: x, height, z, a line a frame.)
    #[test]
    fn the_harbour_is_walked_all_the_way_round() {
        let root = env!("CARGO_MANIFEST_DIR");
        let read = |p: String| -> serde_json::Value { serde_json::from_slice(&std::fs::read(&p).expect(&p)).expect(&p) };
        let doc = read(std::env::var("RAY_WALK_SCENE").unwrap_or(format!("{root}/saves/harbour.json")));
        let way = read(std::env::var("RAY_WALK_WAY").unwrap_or(format!("{root}/tools/scenes/harbour-walk.json")));
        let sc = Scene::from_value(&doc, &mut TerrainCache::default()).unwrap();
        let calm = |_: f64, _: f64| 0.0;
        let n = |v: &serde_json::Value| v.as_f64().expect("a number");
        let eye = &doc["camera"]["position"];
        let mut g = spawn(&sc, [n(&eye[0]), n(&eye[1]), n(&eye[2])]);
        run_in(&sc, &mut g, (0.0, 0.0), IDLE, 1.0, G, Some(&calm));
        assert!(g.grounded && (g.height - HUMAN).abs() < 0.1, "should stand at the start, a person's height: {:?}, {} m", g.feet, g.height);
        let mut track = String::new();
        let mut wrong = Vec::new();
        for leg in way["way"].as_array().expect("the way") {
            let name = leg["name"].as_str().unwrap_or("?");
            let to = [n(&leg["to"][0]), n(&leg["to"][1])];
            let gap = |g: &Game| (to[0] - g.feet[0]).hypot(to[1] - g.feet[2]);
            let (swim, near) = (leg["swim"] == true, leg["near"].as_f64().unwrap_or(0.3));
            let input = Input { forward: 1.0, run: leg["run"] == true, ..IDLE };
            // (under water it swims the way it looks)
            let pitch = leg["look"].as_f64().unwrap_or(0.0).to_radians() as f32;
            // (as long as it takes at an easy pace, and a while more)
            let mut left = gap(&g) / if swim { 0.8 } else { 1.7 } + 2.5;
            while gap(&g) > near && left > 0.0 {
                let yaw = (g.feet[0] - to[0]).atan2(g.feet[2] - to[1]) as f32;
                run_in(&sc, &mut g, (yaw, pitch), input, 1.0 / 60.0, G, Some(&calm));
                track += &format!("{:.3},{:.3},{:.3}\n", g.feet[0], g.feet[1], g.feet[2]);
                left -= 1.0 / 60.0;
            }
            let there = gap(&g) <= near;
            let high = leg["feet"].as_f64().is_none_or(|y| (g.feet[1] - y).abs() < leg["within"].as_f64().unwrap_or(0.12));
            if !there || !high {
                wrong.push(format!("{name}: {} at {:.2?} ({:.2} m tall), to {to:?} with its feet at {}", if there { "too high or low," } else { "did not get there," }, g.feet, g.height, leg["feet"]));
            }
            if !there {
                // (the rest of the way is told of too, from where this leg was to end)
                let y = leg["feet"].as_f64().unwrap_or(0.0);
                g = spawn(&sc, [to[0], y + EYE * HUMAN + 0.02, to[1]]);
                run_in(&sc, &mut g, (0.0, 0.0), IDLE, 0.5, G, Some(&calm));
            }
        }
        if let Ok(dir) = std::env::var("RAY_WALK_DIR") {
            std::fs::write(std::path::Path::new(&dir).join("harbour-track.csv"), track).unwrap();
        }
        assert!(wrong.is_empty(), "{} legs went wrong:\n{}", wrong.len(), wrong.join("\n"));
    }

    /// Scripted walks, a frame a line, to measure how the walker moves:
    /// RAY_WALK_DIR=dir cargo test --release measure_walks -- --ignored
    #[test]
    #[ignore = "a helper: writes files"]
    fn measure_walks() {
        let dir = std::path::PathBuf::from(std::env::var("RAY_WALK_DIR").expect("RAY_WALK_DIR"));
        std::fs::create_dir_all(&dir).unwrap();
        let go = Input { forward: 1.0, ..IDLE };
        let fast = Input { run: true, ..go };
        let jump = Input { jump: true, ..go };
        // twelve steps of 17 cm, 28 cm deep, up from z -2 to a landing
        let mut stairs = vec![serde_json::json!({ "type": "plane" })];
        for k in 0..12 {
            let top = 0.17 * (k + 1) as f64;
            stairs.push(serde_json::json!({ "type": "box", "size": [4, top, 0.28], "position": [0, 0.5 * top, -2.14 - 0.28 * k as f64] }));
        }
        stairs.push(serde_json::json!({ "type": "box", "size": [4, 2.04, 30], "position": [0, 1.02, -20.36] }));
        let stairs = serde_json::Value::Array(stairs);
        let step = |h: f64| serde_json::json!([{ "type": "plane" }, { "type": "box", "size": [6, h, 6], "position": [0, 0.5 * h, -5] }]);
        // a ramp of 25 degrees, its foot at z -2, onto nothing
        let ramp = serde_json::json!([{ "type": "plane" }, { "type": "box", "size": [6, 4, 20], "position": [0, 1.9, -11.4], "rotation": [25, 0, 0] }]);
        type Walk<'a> = (&'a str, &'a serde_json::Value, D3, f32, f64, Box<dyn Fn(usize) -> Input + 'a>);
        let back = std::f32::consts::PI;
        let (kerb, ledge) = (step(0.12), step(0.4));
        let flat = serde_json::json!([{ "type": "plane" }]);
        let walks: Vec<Walk> = vec![
            ("flat", &flat, [0.0, 1.656, 0.0], 0.0, 3.0, Box::new(move |f| if f < 90 { go } else { IDLE })),
            ("flat-run", &flat, [0.0, 1.656, 0.0], 0.0, 3.0, Box::new(move |f| if f < 90 { fast } else { IDLE })),
            ("turn-back", &flat, [0.0, 1.656, 0.0], 0.0, 3.0, Box::new(move |f| if f < 90 { fast } else { Input { forward: -1.0, ..fast } })),
            ("stairs-up", &stairs, [0.0, 1.656, 0.0], 0.0, 5.0, Box::new(move |_| go)),
            ("stairs-up-run", &stairs, [0.0, 1.656, 0.0], 0.0, 3.0, Box::new(move |_| fast)),
            ("stairs-down", &stairs, [0.0, 2.04 + 1.656, -7.5], back, 5.0, Box::new(move |_| go)),
            ("stairs-down-run", &stairs, [0.0, 2.04 + 1.656, -7.5], back, 3.0, Box::new(move |_| fast)),
            ("kerb-up", &kerb, [0.0, 1.656, 0.0], 0.0, 2.0, Box::new(move |_| go)),
            ("kerb-down", &kerb, [0.0, 0.12 + 1.656, -4.0], back, 2.0, Box::new(move |_| go)),
            ("ledge-up", &ledge, [0.0, 1.656, 0.0], 0.0, 2.0, Box::new(move |_| go)),
            ("ledge-down", &ledge, [0.0, 0.4 + 1.656, -4.0], back, 2.0, Box::new(move |_| go)),
            ("ramp-up", &ramp, [0.0, 1.656, 0.0], 0.0, 3.0, Box::new(move |_| go)),
            ("jump", &flat, [0.0, 1.656, 0.0], 0.0, 3.0, Box::new(move |f| if f == 60 { jump } else { go })),
        ];
        for (name, objects, eye, yaw, secs, keys) in walks {
            let sc = scene(objects.clone());
            let mut g = spawn(&sc, eye);
            run(&sc, &mut g, yaw, IDLE, 0.5);
            let mut out = String::from("t,x,y,z,feet,vx,vy,vz,grounded\n");
            for f in 0..(secs * 60.0) as usize {
                run(&sc, &mut g, yaw, keys(f), 1.0 / 60.0);
                let e = g.eye();
                out += &format!("{:.4},{:.6},{:.6},{:.6},{:.6},{:.5},{:.5},{:.5},{}\n", (f + 1) as f64 / 60.0, e[0], e[1], e[2], g.feet[1], g.vel[0], g.vel[1], g.vel[2], g.grounded as u8);
            }
            std::fs::write(dir.join(format!("{name}.csv")), out).unwrap();
        }
        // a jump pressed so many frames before landing, or after walking off
        // an edge a metre high: does it come?
        let mut out = String::from("what,frames,jumped\n");
        for early in 1..=12 {
            let sc = scene(flat.clone());
            let mut g = spawn(&sc, [0.0, 1.656, 0.0]);
            run(&sc, &mut g, 0.0, IDLE, 0.5);
            run(&sc, &mut g, 0.0, jump, 1.0 / 60.0);
            let mut air = 0;
            let mut twin = 0;
            while !g.grounded {
                run(&sc, &mut g, 0.0, go, 1.0 / 60.0);
                twin += 1;
            }
            let mut g = spawn(&sc, [0.0, 1.656, 0.0]);
            run(&sc, &mut g, 0.0, IDLE, 0.5);
            run(&sc, &mut g, 0.0, jump, 1.0 / 60.0);
            let mut top = 0.0f64;
            for f in 0..twin + 30 {
                run(&sc, &mut g, 0.0, if f + early == twin { jump } else { go }, 1.0 / 60.0);
                air += !g.grounded as usize;
                if f > twin {
                    top = top.max(g.feet[1]);
                }
            }
            out += &format!("before-landing,{early},{}\n", (top > 0.3) as u8);
            let _ = air;
        }
        // (higher than a step, which it walks down)
        let high = step(1.0);
        for late in 1..=12 {
            let sc = scene(high.clone());
            let mut g = spawn(&sc, [0.0, 1.0 + 1.656, -4.0]);
            run(&sc, &mut g, back, IDLE, 0.5);
            let (mut off, mut top) = (None, 0.0f64);
            for f in 0..240 {
                let now = off.is_some_and(|o| f == o + late);
                run(&sc, &mut g, back, if now { jump } else { go }, 1.0 / 60.0);
                if off.is_none() && !g.grounded {
                    off = Some(f);
                }
                if off.is_some_and(|o| f > o + late) {
                    top = top.max(g.feet[1]);
                }
            }
            out += &format!("after-edge,{late},{}\n", (top > 1.2) as u8);
        }
        std::fs::write(dir.join("jumps.csv"), out).unwrap();
    }
}

#[cfg(test)]
mod quicksave {
    use super::*;

    /// The quick save's camera (saves/quicksave.json: kept out of the
    /// repository, so run by hand with --ignored): the walker stands where
    /// the camera is, eye unmoved, overlapping nothing, and stays standing.
    #[test]
    #[ignore]
    fn spawns_at_the_quick_save() {
        let text = std::fs::read_to_string("saves/quicksave.json").expect("no quick save");
        let v: serde_json::Value = serde_json::from_str(&text).unwrap();
        let sc = crate::scene::Scene::from_value(&v, &mut crate::scene::TerrainCache::default()).unwrap();
        let s: crate::settings::Settings = serde_json::from_value(v["render"].clone()).unwrap_or_default();
        let mut cam = crate::start_camera(&sc);
        cam.setup(1015, 825);
        let eye = cam.exact();
        let mut g = crate::render::view_query(&sc, &cam, &s, |ctx, regs| Game::enter(&mut Probe::new(ctx, regs), eye));
        let moved = sub(g.eye(), eye);
        eprintln!("height {:e} m, grounded {}, eye moved {:?}", g.height, g.grounded, moved);
        assert!(moved.iter().all(|c| c.abs() < 1e-12));
        for _ in 0..120 {
            let mut c = cam;
            c.set_exact(g.eye());
            crate::render::view_query(&sc, &c, &s, |ctx, regs| g.step(&mut Probe::new(ctx, regs), (cam.yaw, cam.pitch), &Input::default(), 1.0 / 60.0, G, None));
        }
        let mut c = cam;
        c.set_exact(g.eye());
        let r = RADIUS * g.height;
        let d = crate::render::view_query(&sc, &c, &s, |ctx, regs| Probe::new(ctx, regs).dist(&centres(g.feet, g.height), 1.0));
        eprintln!("after 2 s: feet moved {:?}, grounded {}, sphere clearances {:?} (radius {r:e})", sub(g.feet, feet_below(eye, g.height)), g.grounded, &d[..3]);
        assert!(d[..3].iter().all(|&d| d > 0.9 * r));
    }
}

//! What the scene sounds like: turns what the physics, the walker and the
//! place itself do into the synthesizer's commands (audio/synth.rs), for the
//! sound card and for a steady recording's soundtrack, which has its own
//! synthesizer that runs on the scene's clock, a frame of the video at a
//! time.

use super::game::Game;
use super::physics::{Heard, Other};
use super::{App, emitter};
use crate::audio::family::Family;
use crate::audio::out::Player;
use crate::audio::synth::{Beds, Cmd, FIRES, Place, RUBS, Rain, Rub, Sound, Synth};
use crate::audio::wav::Wav;
use crate::math::Vec3;
use crate::render::trace::{Ray, intersect};
use crate::render::vm::Regs;
use crate::render::{Ctx, pick_ray, query};
use crate::scene::{Object, Scene, Shape, Sky};
use crate::settings::Settings;
use crate::simd::{F8, I8, M8, V8};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// The soundtrack's samples a second, and its loudness (the preferences'
/// volume is for the room one sits in).
const TRACK_RATE: u32 = 48_000;
const TRACK_VOLUME: f32 = 0.55;
/// The same two things are heard striking again after this long (seconds),
/// or, a good deal softer than before, after `ECHO`.
const AGAIN: f64 = 0.07;
const ECHO: f64 = 0.3;
/// What stands fast does not muffle a blow on itself by what of it is as near
/// as this to the blow (metres).
const STRUCK: f32 = 0.6;
/// Blows heard a frame, and a second, at most (the loudest of them).
const BLOWS_A_FRAME: usize = 8;
const BLOWS_A_SECOND: f32 = 45.0;
/// The same of splashes (each is a slap, spray and a handful of bubbles).
const SPLASHES_A_FRAME: usize = 4;
const SPLASHES_A_SECOND: f32 = 12.0;

/// The ears: where they are, which way is right, and how near is near (1
/// for a person; a small walker's world is as much smaller).
#[derive(Clone, Copy, Debug)]
pub struct Ears {
    pub at: Vec3,
    pub right: Vec3,
    pub near: f32,
}

impl Ears {
    pub fn place(&self, p: Vec3) -> Place {
        let d = p - self.at;
        let far = d.length() / (3.0 * self.near);
        // (straight ahead and very close, to neither side)
        Place { gain: 1.0 / (1.0 + far * far.sqrt()), pan: (d.dot(self.right) / (d.length() + 0.4 * self.near)).clamp(-1.0, 1.0), wall: 0.0 }
    }

    /// How far something stands between them and `p`, 0..1: the share of
    /// eight ways there, to points about it, that something is in, as much
    /// as it is large (a post hardly hides a sound). `not` are the objects
    /// the sound is of; and of `near` only what is farther than that from
    /// `p` is in the way: a house's walls are, not the floor or the wall of
    /// it that was struck.
    pub fn wall(&self, ctx: &Ctx, regs: &mut Regs, p: Vec3, not: &[usize], near: (&[usize], f32)) -> f32 {
        let d = p - self.at;
        let (far, about) = (d.length(), 0.15 * self.near);
        // (what is as near as that is beside it)
        let end = far - 2.0 * about;
        if end.is_nan() || end < about {
            return 0.0;
        }
        let ahead = d / far;
        let side = ahead.cross(if ahead.y.abs() < 0.9 { Vec3::Y } else { Vec3::new(1.0, 0.0, 0.0) }).normalize();
        let up = side.cross(ahead);
        let ways: [Vec3; 8] = std::array::from_fn(|i| {
            let (s, c) = (i as f32 * std::f32::consts::FRAC_PI_4).sin_cos();
            // (level with it at the lowest: what lies on the floor has nothing
            // before it but the floor, which the ways below it ran into)
            let o = side * (c * about) + up * (s * about);
            (d + Vec3::new(o.x, o.y.max(0.0), o.z)).normalize()
        });
        let lanes = |f: fn(&Vec3) -> f32| F8::from_array(std::array::from_fn(|i| f(&ways[i])));
        let o = V8::splat(self.at);
        let ray = Ray::new(o, o - V8::splat(ctx.anchor), V8::new(lanes(|v| v.x), lanes(|v| v.y), lanes(|v| v.z)), I8::splat(-1));
        let hit = intersect(ctx, regs, &ray, F8::splat(end), M8::all_true(), 1e-3);
        let (who, t) = (hit.obj.to_array(), hit.t.to_array());
        let in_it = |i: usize| {
            let Some(o) = usize::try_from(who[i]).ok().and_then(|o| ctx.scene.objects.get(o)) else { return 0.0 };
            // (as broad as it is the other way than along: a post is thin)
            let s = o.aabb.size();
            let broad = s.x.max(s.y).min(s.x.min(s.y).max(s.z));
            let its_own = not.contains(&o.doc_index) || near.0.contains(&o.doc_index) && (self.at + ways[i] * t[i] - p).length() < near.1;
            if its_own || o.ghost { 0.0 } else { (broad / (0.5 * self.near)).min(1.0) }
        };
        (0..8).map(in_it).sum::<f32>() / 8.0
    }
}

/// How hard a blow sounds, 0..1: by its speed, and a little by the weight
/// behind it (a heap of marbles clattering stays under the one big blow).
fn force(v: f32, m: f32) -> f32 {
    ((v / 7.0).max(0.0).powf(1.15) * (m / (m + 3.0)).max(0.0).powf(0.35)).min(1.0)
}

/// The material of object `o` at world point `p`: of the smallest part
/// there, or its first.
fn material_at(o: &Object, p: Vec3) -> usize {
    let Shape::Sdf(prog) = &o.shape else { return o.material as usize };
    let near = |b: &crate::math::Aabb| {
        let q = p.max(b.min).min(b.max);
        (q - p).length_sq() < 0.03 * 0.03
    };
    let there = prog.leaf_bounds.iter().filter(|(_, b)| near(b)).min_by(|a, b| a.1.size().max_comp().total_cmp(&b.1.size().max_comp()));
    there.or(prog.leaf_bounds.first()).map_or(o.material, |(tag, _)| (tag & 0xffff) as u16) as usize
}

/// What object `o` is made of at `p`.
fn family_at(scene: &Scene, o: &Object, p: Vec3) -> Family {
    // (a terrain is earth unless its material's name says otherwise)
    let name = if matches!(o.shape, Shape::Terrain(_)) && Family::by_name(&o.name).is_none() { "earth" } else { &o.name };
    Family::of(scene.materials.get(material_at(o, p)), name, o.locked)
}

/// Whether it is a drop of something wet, by its material's name.
fn liquid(scene: &Scene, o: &Object, p: Vec3) -> bool {
    scene.materials.get(material_at(o, p)).is_some_and(|m| m.name.to_lowercase().split(|c: char| !c.is_alphabetic()).any(|w| matches!(w, "drop" | "drops" | "droplet" | "water")))
}

fn gap(o: &Object, p: Vec3) -> f32 {
    (p.max(o.aabb.min).min(o.aabb.max) - p).length_sq()
}

/// The object a body is, at `p` (of a group: its member there).
fn part_of(scene: &Scene, top: usize, p: Vec3) -> Option<&Object> {
    scene.objects.iter().filter(|o| o.doc_index == top).min_by(|a, b| gap(a, p).total_cmp(&gap(b, p)))
}

fn size_of(o: &Object) -> f32 {
    let s = o.aabb.size().max_comp();
    if s.is_finite() { s } else { 8.0 }
}

/// Decides which of what happens is heard.
#[derive(Default)]
pub struct Score {
    /// when each pair last struck, and how hard
    last: HashMap<(usize, Other), (f64, f32)>,
    /// blows heard of late (forgotten at BLOWS_A_SECOND)
    lately: f32,
    /// and splashes, at theirs
    wet_lately: f32,
    /// which body's sliding each of the synthesizer's places for that has:
    /// it keeps it for as long as it is heard (by the loudest first, two
    /// things as loud as each other changed places at every frame)
    rubbing: [Option<usize>; RUBS],
}

impl Score {
    /// The sounds of a step of the physics that began at `now` and took
    /// `dt`, and what slides and rolls.
    pub fn physics(&mut self, scene: &Scene, heard: &Heard, now: f64, dt: f32, ears: &Ears, out: &mut Vec<Cmd>) -> [Rub; RUBS] {
        // (what is between: looked at only for what is heard)
        let s = Settings::default();
        let wall = |p: Vec3, not: &[usize], struck: Option<usize>| query(scene, &s, |ctx, regs| ears.wall(ctx, regs, p, not, (struck.as_slice(), STRUCK * ears.near)));
        self.lately = (self.lately - dt * BLOWS_A_SECOND).max(0.0);
        self.wet_lately = (self.wet_lately - dt * SPLASHES_A_SECOND).max(0.0);
        if self.last.len() > 512 {
            self.last.retain(|_, (t, _)| (now - *t).abs() < 1.0);
        }
        // (the walker is soft: what it bumps into thuds rather than rings)
        let soft = |b: Other| if b == Other::Walker { 0.5 } else { 1.0 };
        let mut blows: Vec<_> = heard.blows.iter().map(|b| (b, force(b.v, b.m) * soft(b.b), ears.place(b.at))).collect();
        blows.sort_by(|a, b| (b.1 * b.2.gain).total_cmp(&(a.1 * a.2.gain)));
        let mut left = BLOWS_A_FRAME;
        for (b, f, mut place) in blows {
            if left == 0 || self.lately > (2 * BLOWS_A_FRAME - 1) as f32 || f * place.gain < 2e-3 {
                break;
            }
            let t = now + b.t as f64;
            let key = match b.b {
                // (a pair is one whichever of the two found it)
                Other::Body(o) if o < b.a => (o, Other::Body(b.a)),
                o => (b.a, o),
            };
            // (a clock gone back, a scene opened anew, is no reason for silence)
            if let Some((then, was)) = self.last.get(&key)
                && t >= *then
                && (t - then < AGAIN || (t - then < ECHO && f < 0.5 * was))
            {
                continue;
            }
            self.last.insert(key, (t, f));
            self.lately += 1.0;
            left -= 1;
            let (other, struck) = match b.b {
                Other::Body(o) => (o, None),
                Other::Fixed(i) => (b.a, scene.objects.get(i as usize).map(|o| o.doc_index)),
                Other::Walker => (b.a, None),
            };
            place.wall = wall(b.at, &[b.a, other], struck);
            let part = part_of(scene, b.a, b.at);
            if let Some(o) = part
                && liquid(scene, o, b.at)
            {
                // (a fountain's drops: they patter, nothing rings)
                out.push(Cmd::Play(Sound::Splash { size: size_of(o).min(0.3), speed: b.v }, Place { gain: place.gain * 0.6, ..place }, b.t));
                continue;
            }
            if let Some(o) = part {
                out.push(Cmd::Play(Sound::Hit { family: family_at(scene, o, b.at), size: size_of(o), force: f, planted: false }, place, b.t));
            }
            let (other, planted) = match b.b {
                Other::Body(top) => (part_of(scene, top, b.at), false),
                Other::Fixed(i) => (scene.objects.get(i as usize), true),
                Other::Walker => (None, false),
            };
            if let Some(o) = other {
                let place = if planted { Place { gain: place.gain * 0.7, ..place } } else { place };
                // (of what stands fast only what is near the blow rings)
                let size = if planted { size_of(o).min(2.5) } else { size_of(o) };
                out.push(Cmd::Play(Sound::Hit { family: family_at(scene, o, b.at), size, force: f, planted }, place, b.t));
            }
        }
        let mut splashes: Vec<_> = heard.splashes.iter().map(|s| (s, ears.place(s.at))).filter(|(s, _)| s.enters || s.v > 0.8).collect();
        splashes.sort_by(|a, b| (b.0.v * b.0.size * b.1.gain).total_cmp(&(a.0.v * a.0.size * a.1.gain)));
        for (s, mut place) in splashes.into_iter().take(SPLASHES_A_FRAME) {
            if self.wet_lately > (2 * SPLASHES_A_FRAME - 1) as f32 {
                break;
            }
            self.wet_lately += 1.0;
            // (what splashes does not hide its own splash)
            place.wall = wall(s.at, &[s.a], None);
            // (what is in the water already only stirs it)
            let k = if s.enters { 1.0 } else { 0.3 };
            out.push(Cmd::Play(Sound::Splash { size: s.size, speed: s.v }, Place { gain: place.gain * k, ..place }, s.t));
        }
        let mut rubs: Vec<(usize, Vec3, Rub)> = heard
            .rubs
            .iter()
            .filter_map(|r| {
                let place = ears.place(r.at);
                let k = (r.m / (r.m + 6.0)).powf(0.4) * place.gain;
                let o = part_of(scene, r.a, r.at)?;
                Some((r.a, r.at, Rub { family: Some(family_at(scene, o, r.at)), slide: (r.slide / 5.0).min(1.0) * k, roll: (r.roll / 7.0).min(1.0) * k, size: size_of(o), pan: place.pan, wall: 0.0 }))
            })
            .collect();
        rubs.sort_by(|a, b| (b.2.slide + b.2.roll).total_cmp(&(a.2.slide + a.2.roll)));
        rubs.truncate(RUBS);
        for r in &mut self.rubbing {
            *r = r.filter(|top| rubs.iter().any(|r| r.0 == *top));
        }
        let mut out = [Rub::default(); RUBS];
        for (top, at, mut r) in rubs {
            let have = self.rubbing.iter().position(|r| *r == Some(top)).or_else(|| self.rubbing.iter().position(Option::is_none));
            if let Some(i) = have {
                r.wall = wall(at, &[top], None);
                (self.rubbing[i], out[i]) = (Some(top), r);
            }
        }
        out
    }
}

/// A soundtrack being made: `frames` of a video so far.
pub struct Track {
    synth: Synth,
    wav: Wav,
    fps: u32,
    frames: u64,
    buf: Vec<f32>,
}

impl Track {
    pub fn new(path: &Path, fps: u32) -> std::io::Result<Track> {
        Ok(Track { synth: Synth::new(TRACK_RATE), wav: Wav::create(path, TRACK_RATE)?, fps: fps.max(1), frames: 0, buf: Vec::new() })
    }

    /// The sound of the next frame of the video.
    pub fn frame(&mut self, commands: &[Cmd]) -> std::io::Result<()> {
        for c in commands {
            self.synth.command(*c);
        }
        // (by the count, not a frame's share: no drift at 7 frames a second)
        let at = |f: u64| f * TRACK_RATE as u64 / self.fps as u64;
        let n = (at(self.frames + 1) - at(self.frames)) as usize;
        self.frames += 1;
        self.buf.resize(n * 2, 0.0);
        self.synth.render(&mut self.buf);
        self.wav.write(&self.buf)
    }

    /// (A file that cannot be made whole is removed.)
    pub fn finish(self) -> std::io::Result<PathBuf> {
        let path = self.wav.path.clone();
        self.wav.finish().inspect_err(|_| {
            let _ = std::fs::remove_file(path);
        })
    }

    /// Given up: its file goes.
    fn give_up(self) {
        let path = self.wav.path.clone();
        drop(self);
        let _ = std::fs::remove_file(path);
    }
}

/// The walker as it was a frame ago.
#[derive(Clone, Copy, Default)]
pub(super) struct Walk {
    grounded: bool,
    wet: bool,
    down: f64,
    /// how far it had gone on its feet (Game::walked)
    walked: f64,
    /// metres (a person's) since the last step, seconds since the last stroke
    since_step: f64,
    since_stroke: f64,
}

impl Walk {
    /// As `g` is, its next step still to come.
    pub(super) fn of(g: &Game) -> Walk {
        Walk { grounded: g.grounded, wet: g.wet > 0.02, down: 0.0, walked: g.walked, since_step: 0.0, since_stroke: 0.0 }
    }

    /// As `g` is a frame later, and how hard a foot has come down meanwhile
    /// (0..1), if one has.
    pub(super) fn next(&self, g: &Game) -> (Walk, Option<f64>) {
        let tall = g.height / super::game::HUMAN;
        let across = g.vel[0].hypot(g.vel[2]) / tall;
        let mut walk = Walk { down: -g.vel[1] / tall, since_step: self.since_step, since_stroke: self.since_stroke, ..Walk::of(g) };
        if !g.grounded {
            return (walk, None);
        }
        // (what it has walked, not what it tries to: into a wall, nothing;
        // nor what it was carried along by what it stands on)
        walk.since_step += ((g.walked - self.walked) / tall).clamp(0.0, 2.0);
        let step = if !self.grounded && self.down > 1.0 {
            Some((0.35 + self.down / 12.0).min(1.0))
        } else {
            (walk.since_step > (0.5 + 0.2 * across).min(1.7)).then_some((0.22 + across / 14.0).min(0.7))
        };
        if step.is_some() {
            walk.since_step = 0.0;
        }
        (walk, step)
    }
}

/// Whether a walker that was `was` a frame ago, now `grounded` or `wet`, has
/// just fallen into the water.
fn plunges(was: &Walk, grounded: bool, wet: bool) -> bool {
    wet && !was.wet && !grounded && !was.grounded && was.down > 3.0
}

/// How far the gravity gun is charged, held since `gun`: only in game mode,
/// whatever was held when that ended.
fn gun_charge(playing: bool, gun: Option<f64>, now: f64) -> f32 {
    gun.filter(|_| playing).map_or(0.0, |t0| ((now - t0) as f32 / super::physics::GUN_CHARGE).clamp(0.02, 1.0))
}

/// Something that burns: where, how large, which of the document's objects
/// it is made of, and how far those reach about there as a part of it.
struct Fire {
    at: Vec3,
    size: f32,
    of: Vec<usize>,
    reach: f32,
}

/// The directions the place is felt out in: is it open to the sky, or a room?
const ROUND: usize = 14;

fn round(i: usize) -> Vec3 {
    // (evenly over the sphere but for straight down)
    let y = 1.0 - 1.6 * (i as f32 + 0.5) / ROUND as f32;
    let (s, c) = (i as f32 * 2.399_963).sin_cos();
    let r = (1.0 - y * y).max(0.0).sqrt();
    Vec3::new(r * c, y, r * s)
}

/// The viewer's sound.
pub struct State {
    /// None: it is to be silent (--no-sound, tests), or has not been needed
    player: Option<Player>,
    track: Option<Track>,
    score: Score,
    /// how far the place goes, direction by direction (infinite: the sky)
    reach: [f32; ROUND],
    ray: usize,
    /// burning things, whether anything grows here, and of
    /// which scene that is and when it was looked up
    fires: Vec<Fire>,
    green: bool,
    /// how far something stands before each fire heard
    fire_wall: [f32; FIRES],
    looked: (u64, f64),
    walk: Option<Walk>,
    gun: Option<f64>,
    gun_shot: Option<f64>,
    throwing: f32,
}

impl State {
    /// Whether this run plays nothing, whatever the preference says.
    pub fn silent_run(&self) -> bool {
        !crate::audio::allowed()
    }

    pub fn new() -> State {
        State {
            player: if crate::audio::allowed() { Player::new() } else { None },
            track: None,
            score: Score::default(),
            reach: [f32::INFINITY; ROUND],
            ray: 0,
            fires: Vec::new(),
            green: false,
            fire_wall: [0.0; FIRES],
            looked: (0, f64::NEG_INFINITY),
            walk: None,
            gun: None,
            gun_shot: None,
            throwing: 0.0,
        }
    }

    /// A soundtrack for the video at `video` begins (its file beside it).
    pub fn start_track(&mut self, video: &Path, fps: u32) {
        self.track = Track::new(&video.with_extension("wav"), fps).map_err(|e| eprintln!("ray: the video will have no sound: {e}")).ok();
    }

    /// The window closes: nothing more is heard, whatever is still to finish.
    pub fn close(&mut self) {
        self.player = None;
    }

    /// The soundtrack's file, if there is one.
    pub fn end_track(&mut self) -> Option<PathBuf> {
        self.track.take().and_then(|t| t.finish().map_err(|e| eprintln!("ray: the video has no sound: {e}")).ok())
    }
}

/// Things on fire, by their names and that they glow: "campfire", "flame"
/// (a fractal flame is a volume and no fire), "torch"; and whether anything
/// grows here.
fn look(scene: &Scene) -> (Vec<Fire>, bool) {
    let has = |name: &str, words: &[&str]| {
        let n = name.to_lowercase();
        words.iter().any(|w| n.contains(w))
    };
    const FIRE: &[&str] = &["fire", "flame", "torch", "ember", "lava"];
    const GREEN: &[&str] = &["grass", "forest", "leaf", "leaves", "needles", "moss", "pine", "palm", "meadow", "bush"];
    let burns: Vec<bool> = scene.materials.iter().map(|m| has(&m.name, FIRE) && (m.emission.max_comp() > 0.0 || m.emission2.max_comp() > 0.0)).collect();
    let green = scene.materials.iter().any(|m| has(&m.name, GREEN));
    let mut fires: Vec<Fire> = Vec::new();
    if burns.iter().any(|b| *b) {
        // (an emitter's sparks are of the fire, not fires)
        for o in scene.objects.iter().filter(|o| o.doc_index < emitter::BASE && o.aabb.is_finite()) {
            let m = |i: usize| burns.get(i).copied().unwrap_or(false);
            let b = match &o.shape {
                Shape::Sdf(p) => p.leaf_bounds.iter().filter(|(t, _)| m((t & 0xffff) as usize)).map(|(_, b)| *b).max_by(|a, b| a.size().max_comp().total_cmp(&b.size().max_comp())),
                _ => m(o.material as usize).then_some(o.aabb),
            };
            if let Some(b) = b {
                let (at, size) = ((b.min + b.max) * 0.5, b.size().max_comp());
                // (one fire of the several tongues it is made of)
                match fires.iter_mut().find(|f| (f.at - at).length() < 1.0) {
                    Some(f) => {
                        (f.size, f.reach) = (f.size.max(size), f.reach.max((f.at - at).length() + size));
                        if !f.of.contains(&o.doc_index) {
                            f.of.push(o.doc_index);
                        }
                    }
                    None => fires.push(Fire { at, size, of: vec![o.doc_index], reach: size }),
                }
            }
        }
    }
    (fires, green)
}

/// The rain as it is heard: `fall`, how hard it rains; on `wet` ground there
/// are puddles, and water (the ears so far above it) is louder, the nearer;
/// `over`: what is overhead, if anything, which keeps it off, all of it
/// where the place is `closed` in and a part of it under a tree or an
/// awning, and rings if it is metal.
fn rain_heard(fall: f32, wet: f32, above_water: Option<f32>, over: Option<Family>, closed: f32) -> Rain {
    let near = above_water.map_or(0.0, |up| if up < 0.0 { 1.0 } else { 1.0 / (1.0 + up / 5.0) });
    let roof = if over.is_some() { 0.3 + 0.7 * closed } else { 0.0 };
    Rain { fall, water: near.max(wet * 0.25), metal: if over == Some(Family::Metal) { 1.0 } else { 0.0 }, roof }
}

/// How far something stands between the ears and a fire (not the fire, nor
/// the logs it burns on: it hid itself from whoever was small beside it).
fn fire_wall(scene: &Scene, settings: &Settings, ears: &Ears, fire: &Fire) -> f32 {
    query(scene, settings, |ctx, regs| ears.wall(ctx, regs, fire.at, &[], (&fire.of, fire.reach)))
}

impl App {
    /// This frame's sound: what happened in it (`dt` seconds of the scene),
    /// to the sound card, or for a steady recording (`frame`: it has moved
    /// on a frame of the video) into its soundtrack.
    pub(super) fn sound_frame(&mut self, focused: bool, dt: f32, frame: bool) {
        let steady = self.steady.is_some();
        let on = self.config.sound && self.config.volume > 0.0;
        if let Some(p) = &mut self.sound.player {
            p.set_on(on);
        }
        let aloud = on && self.sound.player.is_some();
        if !aloud && self.sound.track.is_none() {
            self.world.heard = None;
            self.sound.walk = None;
            return;
        }
        self.world.heard.get_or_insert_default();
        if steady && (!frame || self.sound.track.is_none()) {
            // (the scene stands still while a frame is drawn, and moves a
            // step now and then: aloud it is chopped to pieces)
            if let Some(p) = &mut self.sound.player {
                p.play(Cmd::Beds(Beds::default()));
            }
            return;
        }
        let mut out = Vec::new();
        let mut beds = self.sound_beds(dt);
        self.sound_walker(dt, &mut beds, &mut out);
        let (now, cam) = (self.now(), self.view_cam());
        let ears = Ears { at: cam.pos, right: cam.r, near: self.ears_near() };
        if self.paused.is_none() && !self.world.bodies.is_empty()
            && let Some(heard) = &self.world.heard
        {
            beds.rubs = self.sound.score.physics(&self.scene, heard, now, dt, &ears, &mut out);
        }
        if let Some(track) = &mut self.sound.track {
            beds.volume = TRACK_VOLUME;
            beds.ambience = self.config.ambience.clamp(0.0, 1.0);
            out.push(Cmd::Beds(beds));
            if let Err(e) = track.frame(&out) {
                eprintln!("ray: the video's sound ends here: {e}");
                if let Some(t) = self.sound.track.take() {
                    t.give_up();
                }
            }
            return;
        }
        if let Some(p) = &mut self.sound.player {
            // (a volume as it is heard: half way is a quarter of the power's
            // amplitude)
            let v = self.config.volume.clamp(0.0, 1.0);
            beds.volume = v * v;
            // the place falls silent while the scene is held still and while
            // one is at work in another window or choosing a scene
            beds.ambience = if focused && self.paused.is_none() && self.file_dialog.is_none() { self.config.ambience.clamp(0.0, 1.0) } else { 0.0 };
            p.play(Cmd::Beds(beds));
            for c in out {
                p.play(c);
            }
        }
    }

    /// How near is near to the ears: as much smaller for a small walker.
    fn ears_near(&self) -> f32 {
        self.game.as_ref().map_or(1.0, |g| (g.height / super::game::HUMAN).clamp(0.02, 50.0) as f32)
    }

    /// The place: wind, water, rain, the night, fires, and how closed in it is.
    fn sound_beds(&mut self, dt: f32) -> Beds {
        let cam = self.view_cam();
        let now = self.now();
        // (looked at again when the scene is another, twice a second at most:
        // a falling thing makes another every frame)
        if self.sound.looked.0 != self.scene_id && (now - self.sound.looked.1).abs() > 0.5 {
            self.sound.looked = (self.scene_id, now);
            (self.sound.fires, self.sound.green) = look(&self.scene);
        }
        // one direction a frame
        if dt > 0.0 {
            let i = self.sound.ray;
            self.sound.ray = (i + 1) % ROUND;
            self.sound.reach[i] = pick_ray(&self.scene, &cam, &self.settings, cam.pos, round(i)).map_or(f32::INFINITY, |p| p.t);
        }
        let near = self.ears_near();
        let share = |far: f32| self.sound.reach.iter().filter(|r| **r > far * near).count() as f32 / ROUND as f32;
        // open to the wind: most ways lead far off
        let open = ((share(60.0) - 0.15) / 0.45).clamp(0.0, 1.0);
        let closed = 1.0 - ((share(25.0) - 0.08) / 0.4).clamp(0.0, 1.0);
        let env = &self.scene.env;
        let y = cam.pos.y;
        let mut beds = Beds::default();
        if env.sky != Sky::Off {
            // (a breeze on the ground, a wind a hundred metres up)
            let height = (y.max(0.0) / 4.0 + 1.0).log2() / 5.0;
            beds.wind = open * (0.2 + 0.6 * height).min(0.9);
            if self.sound.green && (env.night > 0.5 || env.sky == Sky::Stars) {
                beds.night = open.max(0.3) * (1.0 - y.max(0.0) / 60.0).clamp(0.0, 1.0);
            }
        }
        if let Some((level, _)) = self.scene.water {
            beds.under = y < level;
            // (moving water: it stands still, it says nothing)
            if self.waves_moving() {
                let up = (y - level).abs();
                beds.sea = (0.35 + 0.65 * self.scene.wave_height.min(1.5)).min(1.0) / (1.0 + up / 14.0) * if beds.under { 0.5 } else { 1.0 };
            }
        }
        if env.rain > 0.0 {
            // (what keeps the rain off in the picture does here)
            let over = pick_ray(&self.scene, &cam, &self.settings, cam.pos, crate::render::weather::UP.normalize());
            let over = over.filter(|p| self.scene.shelters(p.object as usize)).map(|p| family_at(&self.scene, &self.scene.objects[p.object as usize], p.point));
            beds.rain = rain_heard(env.rain, env.wet, self.scene.water.map(|(level, _)| y - level), over, closed);
        }
        if beds.under {
            (beds.wind, beds.night) = (0.0, 0.0);
        }
        beds.room = closed;
        let ears = Ears { at: cam.pos, right: cam.r, near };
        let mut fires: Vec<(usize, Place)> = self.sound.fires.iter().map(|f| (ears.place(f.at), f.size)).map(|(p, s)| Place { gain: p.gain * (s / 0.6).clamp(0.05, 1.5), ..p }).enumerate().collect();
        fires.sort_by(|a, b| b.1.gain.total_cmp(&a.1.gain));
        fires.truncate(FIRES);
        // (the loudest, each keeping its place among them; what stands before
        // one is looked at as often as the place is felt out)
        fires.sort_by_key(|f| f.0);
        let i = self.sound.ray % FIRES;
        if let Some((k, _)) = fires.get(i) {
            self.sound.fire_wall[i] = fire_wall(&self.scene, &self.settings, &ears, &self.sound.fires[*k]);
        }
        beds.fires = std::array::from_fn::<_, FIRES, _>(|i| fires.get(i).map_or(Place::default(), |f| Place { wall: self.sound.fire_wall[i], ..f.1 }));
        beds
    }

    /// The walker's steps, landings, strokes, gun and rocket, and a throw
    /// charging in the editor.
    fn sound_walker(&mut self, dt: f32, beds: &mut Beds, out: &mut Vec<Cmd>) {
        const HERE: Place = Place { gain: 0.8, pan: 0.0, wall: 0.0 };
        let now = self.now();
        let throwing = self.charge.map_or(0.0, |t| (t.elapsed().as_secs_f32() / super::physics::CHARGE_TIME).clamp(0.02, 1.0));
        if throwing == 0.0 && self.sound.throwing > 0.05 {
            out.push(Cmd::Play(Sound::Whoosh { force: 0.3 + 0.7 * self.sound.throwing }, HERE, 0.0));
        }
        self.sound.throwing = throwing;
        beds.charge = throwing * 0.7;
        if self.gun_shot != self.sound.gun_shot {
            self.sound.gun_shot = self.gun_shot;
            if let (Some(t0), Some(t)) = (self.sound.gun, self.gun_shot) {
                out.push(Cmd::Play(Sound::Shot { charge: ((t - t0) as f32 / super::physics::GUN_CHARGE).clamp(0.0, 1.0) }, HERE, 0.0));
            }
        }
        self.sound.gun = self.gun;
        beds.charge = beds.charge.max(gun_charge(self.game.is_some(), self.gun, now));
        let Some(g) = &self.game else {
            self.sound.walk = None;
            return;
        };
        beds.rocket = g.power as f32;
        let tall = g.height / super::game::HUMAN;
        let up = g.up();
        // (its velocity is in its own frame, where up is y)
        let across = g.vel[0].hypot(g.vel[2]) / tall;
        let speed = (across * across + (g.vel[1] / tall).powi(2)).sqrt();
        let was = self.sound.walk.unwrap_or_else(|| Walk::of(g));
        let wet = g.wet > 0.02;
        let (mut walk, step) = was.next(g);
        if !g.grounded && was.grounded && g.vel[1] / tall > 1.5 && g.power == 0.0 {
            out.push(Cmd::Play(Sound::Whoosh { force: 0.25 }, HERE, 0.0));
        }
        if (g.diving || (!g.grounded && wet)) && speed > 0.4 {
            walk.since_stroke += dt as f64;
            if walk.since_stroke > 0.95 - (0.12 * speed).min(0.45) {
                walk.since_stroke = 0.0;
                out.push(Cmd::Play(Sound::Stroke { force: (0.35 + 0.2 * speed as f32).min(1.0) }, HERE, 0.0));
            }
        }
        if plunges(&was, g.grounded, wet) {
            out.push(Cmd::Play(Sound::Splash { size: 0.6 * tall.clamp(0.3, 4.0) as f32, speed: was.down as f32 }, HERE, 0.0));
            walk.since_stroke = 0.0;
        }
        if let Some(force) = step {
            let down = Vec3::new(-up[0] as f32, -up[1] as f32, -up[2] as f32);
            let cam = self.view_cam();
            let family = pick_ray(&self.scene, &cam, &self.settings, cam.pos, down)
                .and_then(|p| self.scene.objects.get(p.object as usize).map(|o| family_at(&self.scene, o, p.point)))
                .unwrap_or(Family::Stone);
            out.push(Cmd::Play(Sound::Step { family, force: force as f32, tall: tall.clamp(0.3, 4.0) as f32, wet: wet && g.wet < 0.6 }, HERE, 0.0));
        }
        self.sound.walk = Some(walk);
    }
}

#[cfg(test)]
mod tests {
    use super::super::physics::{Blow, Splash};
    use super::*;
    use crate::scene::TerrainCache;

    fn scene() -> Scene {
        let doc = serde_json::json!({
            "materials": { "old iron": {}, "oak": {}, "campfire": { "emission": [9, 4, 1] }, "lamp": { "emission": [9, 9, 9] }, "pine needles": {} },
            "objects": [
                { "type": "plane" },
                { "type": "box", "size": [1, 1, 1], "position": [0, 0.5, 0], "material": "oak" },
                { "type": "union", "position": [3, 1, 0], "children": [
                    { "type": "box", "size": [0.2, 2, 0.2], "material": "oak" },
                    { "type": "sphere", "radius": 0.3, "position": [0, 1.2, 0], "material": "old iron" }] },
                { "type": "sphere", "radius": 0.4, "position": [0, 0.4, 6], "material": "campfire" },
                { "type": "sphere", "radius": 0.4, "position": [9, 0.4, 6], "material": "lamp" },
                { "type": "sphere", "radius": 0.4, "position": [9, 0.4, 9], "material": "pine needles" }
            ]
        });
        Scene::from_value(&doc, &mut TerrainCache::default()).unwrap()
    }

    const EARS: Ears = Ears { at: Vec3::new(0.0, 1.0, 3.0), right: Vec3::new(1.0, 0.0, 0.0), near: 1.0 };

    fn blow(a: usize, v: f32, t: f32) -> Blow {
        Blow { a, b: Other::Fixed(0), at: Vec3::new(0.0, 0.0, 0.0), v, m: 100.0, t }
    }

    /// What is struck sounds of the part that was struck; only what glows
    /// and is called a fire is one.
    #[test]
    fn things_sound_of_what_they_are() {
        let s = scene();
        let at = |top, p| family_at(&s, part_of(&s, top, p).unwrap(), p);
        assert_eq!(at(1, Vec3::new(0.0, 0.0, 0.0)), Family::Wood);
        assert_eq!(at(2, Vec3::new(3.0, 0.1, 0.0)), Family::Wood);
        assert_eq!(at(2, Vec3::new(3.0, 2.5, 0.0)), Family::Metal);
        assert_eq!(at(0, Vec3::ZERO), Family::Stone);
        let (fires, green) = look(&s);
        assert!(fires.len() == 1 && (fires[0].at.z - 6.0).abs() < 0.1 && green, "{} fires", fires.len());
    }

    /// Farther is fainter, and to the right is right.
    #[test]
    fn ears_tell_where() {
        let p = |x, z| EARS.place(Vec3::new(x, 1.0, z));
        assert!(p(0.0, 2.0).gain > 2.0 * p(0.0, -7.0).gain && p(0.0, -7.0).gain > 4.0 * p(0.0, -60.0).gain);
        assert!(p(5.0, 3.0).pan > 0.8 && p(-5.0, 3.0).pan < -0.8 && p(0.0, 0.0).pan.abs() < 1e-3);
        assert!(p(0.0, 3.0).pan == 0.0 && p(0.0, 3.0).gain == 1.0);
    }

    /// Two things chattering against each other are heard now and then, not
    /// at every contact; a heap falling, only so many a second.
    #[test]
    fn contacts_do_not_buzz() {
        let s = scene();
        let mut score = Score::default();
        let dt = 1.0 / 60.0;
        let hits = |score: &mut Score, blows: &dyn Fn(usize) -> Vec<Blow>| {
            let mut out = Vec::new();
            for f in 0..60 {
                let heard = Heard { blows: blows(f), ..Default::default() };
                score.physics(&s, &heard, f as f64 * dt as f64, dt, &EARS, &mut out);
            }
            out.len()
        };
        // (a blow is two sounds: the thing's and the floor's)
        let n = hits(&mut score, &|_| vec![blow(1, 0.3, 0.0), blow(1, 0.3, 0.008)]);
        assert!((4..=30).contains(&n), "{n}");
        let n = hits(&mut Score::default(), &|_| (0..60).map(|k| blow(1 + k, 5.0, 0.0)).collect());
        assert!(n <= 2 * (BLOWS_A_SECOND as usize + 2 * BLOWS_A_FRAME), "{n}");
        // (a hard blow, then its bounces: the soft ones right after are part of it)
        let n = hits(&mut Score::default(), &|f| if f < 10 { vec![blow(1, if f == 0 { 6.0 } else { 0.5 }, 0.0)] } else { Vec::new() });
        assert_eq!(n, 2);
    }

    /// Behind a wall what falls is muffled, beside its edge partly; not by
    /// the floor it falls on, itself, or a post.
    #[test]
    fn walls_are_in_the_way() {
        let doc = serde_json::json!({ "objects": [
            { "type": "plane" },
            { "type": "box", "size": [6, 5, 0.2], "position": [0, 2.5, -2] },
            { "type": "box", "size": [0.5, 0.5, 0.5], "position": [0, 0.25, -5] },
            { "type": "cylinder", "radius": 0.04, "height": 3, "position": [6, 1.5, -2] }
        ] });
        let s = Scene::from_value(&doc, &mut TerrainCache::default()).unwrap();
        let ears = Ears { at: Vec3::new(0.0, 1.6, 2.0), ..EARS };
        let wall = |p: Vec3, not: &[usize]| query(&s, &Settings::default(), |ctx, regs| ears.wall(ctx, regs, p, not, (&[], 0.0)));
        assert!(wall(Vec3::new(0.0, 0.0, -5.0), &[2, 0]) > 0.95, "{}", wall(Vec3::new(0.0, 0.0, -5.0), &[2, 0]));
        assert_eq!(wall(Vec3::new(0.0, 0.0, -1.0), &[2, 0]), 0.0, "in front of it");
        assert_eq!(wall(Vec3::new(0.0, 0.0, 1.0), &[]), 0.0, "on the floor at its feet");
        assert!(wall(Vec3::new(12.0, 0.1, -6.0), &[]) < 0.1, "a post: {}", wall(Vec3::new(12.0, 0.1, -6.0), &[]));
        // (past its edge, at x 3: hidden, half, not)
        let edge: Vec<f32> = [5.0, 5.25, 5.5, 6.2].iter().map(|x| wall(Vec3::new(*x, 0.5, -5.0), &[])).collect();
        assert!(edge[0] > 0.95 && edge[3] < 0.05 && edge.windows(2).all(|w| w[1] <= w[0]), "{edge:?}");
        // (out in the open nothing is in the way of what lies on the floor,
        // however far: what slides there, or two things struck together)
        let open = Scene::from_value(&serde_json::json!({ "objects": [{ "type": "plane" }] }), &mut TerrainCache::default()).unwrap();
        for far in [1.0, 3.0, 10.0, 60.0] {
            for near in [0.2, 1.0, 1.8] {
                let ears = Ears { at: Vec3::new(0.0, 0.9 * near, 0.0), near, ..EARS };
                let w = query(&open, &Settings::default(), |ctx, regs| ears.wall(ctx, regs, Vec3::new(0.3, 0.0, -far), &[5], (&[], 0.0)));
                assert_eq!(w, 0.0, "{far} m off on the open floor, ears {near}");
            }
        }
        // (a stone does not hide its own splash, whatever is behind it)
        let mut out = Vec::new();
        let near = Heard { splashes: vec![super::super::physics::Splash { a: 2, at: Vec3::new(0.0, 0.1, -5.3), v: 4.0, size: 0.5, enters: true, t: 0.0 }], ..Default::default() };
        let beside = Ears { at: Vec3::new(0.0, 0.4, -3.0), ..EARS };
        Score::default().physics(&s, &near, 0.0, 0.016, &beside, &mut out);
        assert!(out.len() == 1 && matches!(out[0], Cmd::Play(_, p, _) if p.wall == 0.0), "{out:?}");
        // and it is what the blow is played with
        let mut out = Vec::new();
        let far = Heard { blows: vec![Blow { a: 2, b: Other::Fixed(0), at: Vec3::new(0.0, 0.0, -5.0), v: 5.0, m: 20.0, t: 0.0 }], ..Default::default() };
        Score::default().physics(&s, &far, 0.0, 0.016, &ears, &mut out);
        assert!(out.len() == 2 && out.iter().all(|c| matches!(c, Cmd::Play(_, p, _) if p.wall > 0.95)), "{out:?}");
    }

    /// A fire does not muffle itself, however small the ears' owner: a ball
    /// of it, or the night scene's camp fire among its logs; a wall before it
    /// does.
    #[test]
    fn a_fire_is_not_in_its_own_way() {
        let heard = |s: &Scene, ears: &Ears| {
            let fires = look(s).0;
            assert!(!fires.is_empty());
            fire_wall(s, &Settings::default(), ears, &fires[0])
        };
        let s = scene();
        let mut wrong = Vec::new();
        for near in [0.2, 0.4, 1.0, 1.8] {
            let w = heard(&s, &Ears { near, ..EARS });
            if w > 0.0 {
                wrong.push(format!("a ball of it, ears {near}: {w}"));
            }
        }
        let mut v: serde_json::Value = serde_json::from_slice(&std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/saves/night.json")).unwrap()).unwrap();
        let night = Scene::from_value(&v, &mut TerrainCache::default()).unwrap();
        let fire = look(&night).0[0].at;
        for tall in [1.8, 1.2, 0.7, 0.3] {
            for far in [1.5, 3.0, 6.0] {
                let ears = Ears { at: Vec3::new(fire.x + far, 0.15 + 0.92 * tall, fire.z), near: tall / 1.8, ..EARS };
                let w = heard(&night, &ears);
                if w > 0.1 {
                    wrong.push(format!("{tall} m tall, {far} m from the camp fire: {w:.2}"));
                }
            }
        }
        assert!(wrong.is_empty(), "how far each is behind itself:\n{}", wrong.join("\n"));
        // (the same with a wall put up between)
        let wall = serde_json::json!({ "type": "box", "size": [0.2, 6, 8], "position": [fire.x + 1.5, 3, fire.z] });
        v["objects"].as_array_mut().unwrap().push(wall);
        let night = Scene::from_value(&v, &mut TerrainCache::default()).unwrap();
        let ears = Ears { at: Vec3::new(fire.x + 3.0, 1.6, fire.z), ..EARS };
        assert!(heard(&night, &ears) > 0.95, "{}", heard(&night, &ears));
    }

    /// What falls on the floor of a house modelled as one object is muffled
    /// by that one's walls to who stands outside, not to who is in there; and
    /// neither a floor nor a wall muffles a blow on its own near side.
    #[test]
    fn a_house_muffles_what_falls_in_it() {
        let part = |size: [f64; 3], at: [f64; 3]| serde_json::json!({ "type": "box", "size": size, "position": at });
        let doc = serde_json::json!({ "objects": [
            { "type": "plane" },
            { "type": "union", "locked": true, "children": [part([8.0, 0.2, 8.0], [0.0, 0.1, 0.0]), part([8.0, 3.0, 0.2], [0.0, 1.5, 3.9]), part([8.0, 3.0, 0.2], [0.0, 1.5, -3.9]), part([0.2, 3.0, 8.0], [3.9, 1.5, 0.0]), part([0.2, 3.0, 8.0], [-3.9, 1.5, 0.0])] },
            { "type": "box", "size": [0.4, 0.4, 0.4], "position": [0, 0.4, 0] }
        ] });
        let s = Scene::from_value(&doc, &mut TerrainCache::default()).unwrap();
        assert_eq!(s.objects.len(), 3);
        let heard = |ear: Vec3, at: Vec3| {
            let mut out = Vec::new();
            let heard = Heard { blows: vec![Blow { a: 2, b: Other::Fixed(1), at, v: 5.0, m: 20.0, t: 0.0 }], ..Default::default() };
            Score::default().physics(&s, &heard, 0.0, 0.016, &Ears { at: ear, ..EARS }, &mut out);
            let walls: Vec<f32> = out.iter().filter_map(|c| if let Cmd::Play(_, p, _) = c { Some(p.wall) } else { None }).collect();
            assert!(walls.len() == 2 && walls[0] == walls[1], "{walls:?}");
            walls[0]
        };
        let floor = Vec3::new(0.0, 0.2, 0.0);
        assert!(heard(Vec3::new(0.0, 1.6, 8.0), floor) > 0.95, "outside: {}", heard(Vec3::new(0.0, 1.6, 8.0), floor));
        for ear in [Vec3::new(0.0, 1.8, 3.0), Vec3::new(-3.0, 0.5, -3.0), Vec3::new(1.0, 2.8, 0.0)] {
            assert_eq!(heard(ear, floor), 0.0, "in there, at {ear:?}");
            assert_eq!(heard(ear, Vec3::new(3.8, 1.5, 0.5)), 0.0, "against its wall, from {ear:?}");
        }
    }

    /// Two things that slide about as loud as each other keep their places
    /// in the synthesizer, whichever is the louder at a frame.
    #[test]
    fn what_slides_keeps_its_place() {
        let s = scene();
        let mut score = Score::default();
        let mut out = Vec::new();
        let mut at = Vec::new();
        for f in 0..20 {
            let rub = |a: usize, slide: f32| super::super::physics::Rubbing { a, at: Vec3::new(a as f32, 0.0, 0.0), slide, roll: 0.0, m: 20.0 };
            let (x, y) = if f % 2 == 0 { (2.0, 2.1) } else { (2.1, 2.0) };
            let mut rubs = vec![rub(1, x), rub(2, y)];
            if f < 10 {
                rubs.insert(0, rub(4, 3.0));
            }
            at.push(score.physics(&s, &Heard { rubs, ..Default::default() }, f as f64 / 60.0, 1.0 / 60.0, &EARS, &mut out).map(|r| r.size));
        }
        let one = size_of(&s.objects[1]);
        let i = at[0].iter().position(|v| *v == one).unwrap();
        assert!(at.iter().all(|r| r[i] == one), "{at:?}");
        assert!(at.windows(2).filter(|w| w[0] != w[1]).count() == 1, "only the third's end changes anything: {at:?}");
    }

    #[test]
    fn splashes_are_heard() {
        let s = scene();
        let splash = |v, enters| Heard { splashes: vec![Splash { a: 1, at: Vec3::ZERO, v, size: 0.5, enters, t: 0.0 }], ..Default::default() };
        let n = |h: Heard| {
            let mut out = Vec::new();
            Score::default().physics(&s, &h, 0.0, 0.016, &EARS, &mut out);
            out.len()
        };
        assert_eq!((n(splash(4.0, true)), n(splash(0.3, true)), n(splash(0.3, false))), (1, 1, 0));
        // (a heap of things thrown in: only so many a second)
        let (mut score, mut out) = (Score::default(), Vec::new());
        for f in 0..60 {
            let h = Heard { splashes: vec![Splash { a: 1, at: Vec3::ZERO, v: 4.0, size: 0.5, enters: true, t: 0.0 }; 9], ..Default::default() };
            score.physics(&s, &h, f as f64 / 60.0, 1.0 / 60.0, &EARS, &mut out);
        }
        assert!(out.len() <= SPLASHES_A_SECOND as usize + 2 * SPLASHES_A_FRAME, "{}", out.len());
    }

    /// Falling in is heard every time, not only before the first stroke.
    #[test]
    fn every_plunge_is_heard() {
        let air = Walk { down: 6.0, ..Default::default() };
        assert!(plunges(&air, false, true));
        // swimming, sinking fast: in already
        assert!(!plunges(&Walk { wet: true, since_stroke: 0.4, ..air }, false, true));
        // out again, and in, a stroke half done
        assert!(plunges(&Walk { since_stroke: 0.4, ..air }, false, true));
        assert!(!plunges(&Walk { down: 0.5, ..air }, false, true) && !plunges(&air, true, true) && !plunges(&air, false, false));
    }

    /// The gun hums while it is charged, and not once game mode is left
    /// with the button down.
    #[test]
    fn the_gun_is_quiet_outside_game_mode() {
        assert!(gun_charge(true, Some(1.0), 1.75) > 0.3 && gun_charge(true, Some(1.0), 60.0) == 1.0);
        assert_eq!((gun_charge(true, None, 9.0), gun_charge(false, Some(1.0), 9.0)), (0.0, 0.0));
    }

    /// A soundtrack is as long as its video, whatever the frame rate.
    #[test]
    fn a_track_keeps_time() {
        let p = std::env::temp_dir().join(format!("ray-test-{}-track.wav", std::process::id()));
        let mut t = Track::new(&p, 7).unwrap();
        for k in 0..14 {
            let hit = Cmd::Play(Sound::Hit { family: Family::Metal, size: 0.5, force: 1.0, planted: false }, Place { gain: 1.0, pan: 0.0, wall: 0.0 }, 0.0);
            t.frame(&[Cmd::Beds(Beds { volume: 0.5, ..Default::default() }), hit][..if k == 7 { 2 } else { 1 }]).unwrap();
        }
        t.finish().unwrap();
        let b = std::fs::read(&p).unwrap();
        let _ = std::fs::remove_file(&p);
        let n = u32::from_le_bytes(b[40..44].try_into().unwrap()) as usize;
        assert_eq!((n, b.len()), (2 * 48_000 * 4, 44 + 2 * 48_000 * 4));
        let v: Vec<i16> = b[44..].chunks_exact(2).map(|c| i16::from_le_bytes([c[0], c[1]])).collect();
        assert!(v[..48_000 * 2 - 8].iter().all(|x| *x == 0) && v[48_000 * 2..].iter().any(|x| x.abs() > 1000), "the blow comes at its second");
    }

    /// Every kind of sound into WAV files, to listen to or measure:
    /// RAY_SOUND_DIR=dir cargo test --release demo_sounds -- --ignored
    #[test]
    #[ignore = "a helper: writes files"]
    fn demo_sounds() {
        let dir = PathBuf::from(std::env::var("RAY_SOUND_DIR").expect("RAY_SOUND_DIR"));
        std::fs::create_dir_all(&dir).unwrap();
        // (name, seconds, the beds at a time, the sounds that begin in a frame)
        type Script<'a> = (&'a str, u64, &'a dyn Fn(f32) -> Beds, &'a dyn Fn(u64) -> Vec<Sound>);
        let still = |_: f32| Beds::default();
        let none = |_: u64| Vec::new();
        let hits = |family| move |f: u64| if f.is_multiple_of(60) { vec![Sound::Hit { family, size: [0.15, 0.5, 1.5][(f / 60) as usize % 3], force: [0.3, 1.0][(f / 180) as usize % 2], planted: false }] } else { Vec::new() };
        let families: Vec<(String, _)> = Family::ALL.into_iter().map(|f| (format!("hit-{f:?}").to_lowercase(), hits(f))).collect();
        let step = |f: u64| if f.is_multiple_of(30) { vec![Sound::Step { family: Family::ALL[(f / 120) as usize % 8], force: 0.4, tall: 1.0, wet: false }] } else { Vec::new() };
        let splash = |f: u64| if f.is_multiple_of(90) { vec![Sound::Splash { size: [0.1, 0.6, 2.0][(f / 90) as usize % 3], speed: [2.0, 5.0, 9.0][(f / 90) as usize % 3] }] } else { Vec::new() };
        let shot = |f: u64| if f == 90 { vec![Sound::Shot { charge: 1.0 }] } else { Vec::new() };
        let mut scripts: Vec<Script> = vec![
            ("wind", 12, &|_| Beds { wind: 0.6, ..Default::default() }, &none),
            ("sea", 20, &|_| Beds { sea: 0.8, ..Default::default() }, &none),
            ("under-water", 10, &|_| Beds { sea: 0.5, under: true, ..Default::default() }, &none),
            ("drizzle", 10, &|_| Beds { rain: Rain { fall: 0.15, ..Default::default() }, ..Default::default() }, &none),
            ("rain", 12, &|_| Beds { rain: Rain { fall: 0.5, water: 0.2, ..Default::default() }, ..Default::default() }, &none),
            ("downpour", 12, &|_| Beds { rain: Rain { fall: 1.0, water: 0.2, ..Default::default() }, ..Default::default() }, &none),
            ("rain-on-water", 12, &|_| Beds { rain: Rain { fall: 0.5, water: 1.0, ..Default::default() }, ..Default::default() }, &none),
            ("rain-tin-roof", 12, &|_| Beds { rain: Rain { fall: 0.6, water: 0.0, metal: 1.0, roof: 0.4 }, ..Default::default() }, &none),
            // (out of the rain into a house and back)
            ("rain-indoors", 14, &|t| Beds { rain: Rain { fall: 0.6, roof: if (4.0..10.0).contains(&t) { 1.0 } else { 0.0 }, ..Default::default() }, room: if (4.0..10.0).contains(&t) { 0.8 } else { 0.0 }, ..Default::default() }, &none),
            ("breeze", 12, &|_| Beds { wind: 0.2, ..Default::default() }, &none),
            ("night", 12, &|_| Beds { night: 0.8, ..Default::default() }, &none),
            ("campfire-at-night", 12, &|_| Beds { night: 0.8, wind: 0.15, fires: [Place { gain: 0.8, pan: 0.0, wall: 0.0 }, Place::default(), Place::default()], ..Default::default() }, &none),
            ("rocket", 5, &|t| Beds { rocket: if t < 3.0 { (t / 2.0).min(1.0) } else { 0.0 }, ..Default::default() }, &none),
            ("gun", 3, &|t| Beds { charge: if t < 1.5 { t / 1.5 } else { 0.0 }, ..Default::default() }, &shot),
            ("steps", 16, &still, &step),
            ("splashes", 5, &still, &splash),
        ];
        scripts.extend(families.iter().map(|(n, f)| (n.as_str(), 6, &still as &dyn Fn(f32) -> Beds, f as &dyn Fn(u64) -> Vec<Sound>)));
        for (name, secs, beds, sounds) in scripts {
            let mut t = Track::new(&dir.join(format!("{name}.wav")), 60).unwrap();
            for f in 0..secs * 60 {
                let mut c = vec![Cmd::Beds(Beds { volume: TRACK_VOLUME, ambience: 0.5, ..beds(f as f32 / 60.0) })];
                c.extend(sounds(f).into_iter().map(|s| Cmd::Play(s, Place { gain: 0.8, pan: 0.0, wall: 0.0 }, 0.0)));
                t.frame(&c).unwrap();
            }
            t.finish().unwrap();
        }
    }
}

//! Render settings: everything the settings panel controls. A scene file can
//! preset any subset in its "render" block. Changing a trace setting
//! restarts accumulation; post settings (exposure, bloom, ...) do not.

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    /// Whitted-style: sun, sky ambient with AO, point lights, mirror
    /// reflection and refraction chains. Deterministic, noise free.
    Direct,
    /// Monte Carlo path tracing: global illumination, glossy and diffuse
    /// bounces, emissive objects light the scene. Noisy until accumulated.
    PathTrace,
    Normals,
    Albedo,
    Depth,
    /// march iterations of the primary ray, as a heat map: the cost of a scene
    Steps,
    /// each object coloured by what one evaluation of its shape costs
    /// (render/mod.rs prices): which kinds of object are dear or cheap
    Cost,
}

impl Mode {
    pub const ALL: [Mode; 7] = [Mode::Direct, Mode::PathTrace, Mode::Normals, Mode::Albedo, Mode::Depth, Mode::Steps, Mode::Cost];

    pub fn label(self) -> &'static str {
        match self {
            Mode::Direct => "Direct (Whitted)",
            Mode::PathTrace => "Path traced (GI)",
            Mode::Normals => "Normals",
            Mode::Albedo => "Albedo",
            Mode::Depth => "Depth",
            Mode::Steps => "Search steps",
            Mode::Cost => "Object cost",
        }
    }
}

/// Which processors trace the image.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Device {
    Cpu,
    Gpu,
    /// both, the rows split between them by their measured speed
    Both,
}

impl Device {
    pub const ALL: [Device; 3] = [Device::Both, Device::Gpu, Device::Cpu];

    pub fn label(self) -> &'static str {
        match self {
            Device::Cpu => "CPU only",
            Device::Gpu => "GPU only",
            Device::Both => "GPU + CPU",
        }
    }

    /// The next one in `ALL`, round (the G key).
    pub fn next(self) -> Device {
        let i = Device::ALL.iter().position(|&d| d == self).unwrap_or(0);
        Device::ALL[(i + 1) % Device::ALL.len()]
    }
}

/// The frames a second a moving view holds, by drawing at as small a
/// fraction of its resolution as that takes (ui/motion.rs). In a scene file:
/// `"display"`, a number, or `"off"`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MotionRate {
    /// the display's own rate, where the desktop says what it is (60 where
    /// it does not; half or a third of a rate over 90)
    Display,
    /// this many
    Fps(u32),
    /// none: the resolution while moving is the fixed fraction
    /// (`motion_scale`)
    Off,
}

impl MotionRate {
    /// The rates the render panel offers.
    pub const RATES: [u32; 8] = [24, 30, 48, 60, 72, 90, 120, 144];
}

impl Serialize for MotionRate {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self {
            MotionRate::Display => s.serialize_str("display"),
            MotionRate::Fps(n) => s.serialize_u32(*n),
            MotionRate::Off => s.serialize_str("off"),
        }
    }
}

impl<'de> Deserialize<'de> for MotionRate {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<MotionRate, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Raw {
            Number(f64),
            Word(String),
        }
        match Raw::deserialize(d)? {
            Raw::Number(n) if n >= 1.0 => Ok(MotionRate::Fps((n.round() as u32).clamp(5, 240))),
            Raw::Number(_) => Ok(MotionRate::Off),
            Raw::Word(w) if w == "display" => Ok(MotionRate::Display),
            Raw::Word(w) if w == "off" => Ok(MotionRate::Off),
            Raw::Word(w) => Err(serde::de::Error::custom(format!("motion_fps: \"{w}\" is not \"display\", \"off\" or a number of frames a second"))),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    pub mode: Mode,
    /// who traces: the GPU, the CPU, or both sharing every frame
    pub device: Device,
    /// render resolution as a fraction of the window (0.25 .. 2)
    pub scale: f32,
    /// samples per pixel per frame
    pub spp: u32,
    /// average frames while nothing changes (progressive anti-aliasing and GI)
    pub accumulate: bool,
    pub max_samples: u32,
    /// while a still picture has few samples, its grain is filtered out
    /// (render/denoise.rs), less and less as they gather. The samples stay
    /// as they are: a post setting
    pub denoise: bool,
    /// reflection / refraction / GI bounces
    pub bounces: u32,
    pub shadows: bool,
    /// SDF penumbra estimates (Direct) instead of hard shadows
    pub soft_shadows: bool,
    /// penumbra sharpness: higher = harder
    pub shadow_hardness: f32,
    pub ao: bool,
    pub ao_radius: f32,
    pub lights: bool,
    pub light_shadows: bool,
    pub fog: bool,
    /// the environment's fog as a multiple of its density (1: as the scene
    /// has it)
    pub fog_strength: f32,
    /// the environment's haze, as a multiple of its density (0: none), and
    /// the points along each ray its light shafts are found at a sample
    /// (more: smoother sooner, slower)
    pub haze_strength: f32,
    pub haze_detail: u32,
    /// the haze's light bent along a curve: 1 as the light makes it; more,
    /// the haze where the sun reaches holds and brighter grows stronger,
    /// dimmer (in shadow) weaker: more defined beams
    pub haze_contrast: f32,
    pub clouds: bool,
    /// sphere-tracing iterations per object
    pub max_steps: u32,
    /// hit threshold in pixels: larger is faster and blurrier
    pub detail: f32,
    pub max_dist: f32,
    /// while the view or the scene changes: one sample per frame, no extra samples
    pub fast_motion: bool,
    /// while the view or the scene changes: render at this fraction of the
    /// resolution (with `motion_fps`: at most this fraction)
    pub motion_scale: f32,
    /// while the view or the scene changes: the frames a second to hold, by
    /// drawing at as small a fraction of the resolution as that takes
    /// (ui/motion.rs)
    pub motion_fps: MotionRate,
    /// while the view or the scene changes, a path-traced view is drawn
    /// with direct light: one path-traced sample a pixel is all speckle,
    /// direct light is clean (and cheaper). Path traced again when it stops
    pub motion_direct: bool,
    /// while the view or the scene changes, a ray is followed through this
    /// many reflections and refractions at most (0: as many as `bounces`):
    /// deep glass is most of a moving frame's time (the bonsai's 8 bounces:
    /// 19.6 ms where 4 take 12.9), and little of what it adds shows while
    /// the view moves. All of `bounces` again when it stops
    pub motion_bounces: u32,
    /// while the view or the scene changes, its frames are gathered into a
    /// picture of the view's own size (render/temporal.rs): what stands
    /// still turns sharp, edges are smooth
    pub motion_gather: bool,
    /// water waves move, and rain falls on and on (the picture never settles
    /// while there is either)
    pub animate_water: bool,
    // ---- post: no accumulation restart
    pub exposure: f32,
    pub bloom: bool,
    /// the bloom's glow as a multiple (1: as it was made), and the HDR
    /// brightness above which light glows (lower: more of the picture)
    pub bloom_strength: f32,
    pub bloom_threshold: f32,
    pub edge_aa: bool,
    pub vignette: bool,
    /// ACES filmic tone map (off: clamp)
    pub tonemap: bool,
    /// how far bright light keeps its own colour through the tone map,
    /// paling to white the brighter it is (1), rather than each channel
    /// clipping by itself (0), which turns warm lights yellow and coloured
    /// signs pale. Neon and lamps gain by it; a low sun and a fire lose glare
    pub highlight_hue: f32,
    /// the picture's colour, after the tone map: how strong (1 as traced, 0
    /// grey), and how far light and dark are apart about the middle grey (1
    /// as traced)
    pub saturation: f32,
    pub contrast: f32,
    /// its warmth, before the tone map: above 0 the light redder and less
    /// blue (a lower colour temperature), below 0 the other way (-1 .. 1)
    pub warmth: f32,
    /// the stars twinkle (in the post pass: the image keeps accumulating)
    pub twinkle: bool,
    /// a light at the camera (0 = off): it lights what the camera sees, so
    /// the inside of an object or a fractal's crevices show
    pub headlight: f32,
    /// metres over which the headlight fades out
    pub headlight_reach: f32,
    /// the headlight casts shadows (it then hangs a little above the camera,
    /// a thirtieth of its reach, so that they show)
    pub headlight_shadows: bool,
    /// fractals iterate further close up, as fine as the pixels show
    /// (off: always their own iteration counts)
    pub fractal_detail: bool,
    /// depth of field: the lens's radius as a share of the distance in
    /// focus (0: none, a pinhole, everything sharp; 0.01 is a portrait lens
    /// wide open at two metres). Things nearer or farther than the focus
    /// blur, as the samples gather: every pixel's first sample goes through
    /// the lens's middle, so a moving view stays sharp
    pub aperture: f32,
    /// the distance in focus, metres (0: whatever is in the middle of the
    /// view)
    pub focus: f32,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            mode: Mode::Direct,
            device: Device::Both,
            scale: 1.0,
            spp: 1,
            accumulate: true,
            max_samples: 1024,
            denoise: true,
            bounces: 4,
            shadows: true,
            soft_shadows: true,
            shadow_hardness: 24.0,
            ao: true,
            ao_radius: 0.6,
            lights: true,
            light_shadows: true,
            fog: true,
            fog_strength: 1.0,
            haze_strength: 1.0,
            haze_detail: 2,
            haze_contrast: 1.0,
            clouds: true,
            max_steps: 160,
            detail: 1.0,
            max_dist: 1000.0,
            fast_motion: true,
            motion_scale: 1.0,
            motion_fps: MotionRate::Display,
            motion_direct: true,
            motion_bounces: 4,
            motion_gather: false,
            animate_water: false,
            exposure: 1.0,
            bloom: true,
            bloom_strength: 1.0,
            bloom_threshold: 3.5,
            edge_aa: true,
            vignette: true,
            tonemap: true,
            highlight_hue: 0.0,
            saturation: 1.0,
            contrast: 1.0,
            warmth: 0.0,
            twinkle: true,
            headlight: 0.0,
            headlight_reach: 25.0,
            headlight_shadows: false,
            fractal_detail: true,
            aperture: 0.0,
            focus: 0.0,
        }
    }
}

impl Settings {
    /// The bounces of a frame drawn while the view or the scene changes:
    /// `bounces`, `motion_bounces` at most (0: no limit).
    pub fn moving_bounces(&self) -> u32 {
        if self.motion_bounces > 0 { self.bounces.min(self.motion_bounces) } else { self.bounces }
    }

    /// The settings that change the traced image (a change restarts
    /// accumulation; samples per frame do not: the samples go on where they
    /// were, however many a frame).
    pub fn trace_key(&self) -> Settings {
        Settings {
            spp: 1,
            denoise: true,
            exposure: 1.0,
            bloom: true,
            bloom_strength: 1.0,
            bloom_threshold: 3.5,
            edge_aa: true,
            vignette: true,
            tonemap: true,
            highlight_hue: 0.0,
            saturation: 1.0,
            contrast: 1.0,
            warmth: 0.0,
            twinkle: true,
            scale: 1.0,
            fast_motion: true,
            motion_scale: 1.0,
            motion_fps: MotionRate::Display,
            motion_direct: true,
            motion_bounces: 4,
            motion_gather: true,
            device: Device::Both,
            ..*self
        }
    }

    /// Applies a scene's "render" block over the defaults.
    pub fn from_json(v: &serde_json::Value) -> Result<Settings, String> {
        serde_json::from_value(v.clone()).map_err(|e| format!("render settings: {e}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A moving view's frame rate in a scene file: "display", a number, "off".
    #[test]
    fn motion_rates_read_and_write() {
        let read = |v: serde_json::Value| Settings::from_json(&serde_json::json!({ "motion_fps": v })).map(|s| s.motion_fps);
        assert_eq!(read("display".into()), Ok(MotionRate::Display));
        assert_eq!(read(30.into()), Ok(MotionRate::Fps(30)));
        assert_eq!(read(59.94.into()), Ok(MotionRate::Fps(60)));
        assert_eq!(read("off".into()), Ok(MotionRate::Off));
        assert_eq!(read(0.into()), Ok(MotionRate::Off));
        assert!(read("fast".into()).is_err());
        for rate in [MotionRate::Display, MotionRate::Fps(72), MotionRate::Off] {
            let s = Settings { motion_fps: rate, ..Settings::default() };
            let v = serde_json::to_value(s).unwrap();
            assert_eq!(Settings::from_json(&v).unwrap().motion_fps, rate, "{v}");
        }
        // (a scene from before the setting: the display's)
        assert_eq!(Settings::from_json(&serde_json::json!({})).unwrap().motion_fps, MotionRate::Display);
        // it does not change the traced image
        let a = Settings { motion_fps: MotionRate::Fps(30), ..Settings::default() };
        assert_eq!(a.trace_key(), Settings::default().trace_key());
    }

    /// Direct light for a path-traced view in motion: on unless the scene
    /// says otherwise, read from and written to a scene, and not a setting
    /// of the still image (changing it does not start the image anew).
    #[test]
    fn moving_in_direct_light_is_a_setting_of_motion() {
        assert!(Settings::default().motion_direct);
        // (and a moving view's bounces: four at most unless the file says)
        assert_eq!(Settings::default().motion_bounces, 4);
        let deep = Settings::from_json(&serde_json::json!({ "bounces": 8 })).unwrap();
        assert_eq!((deep.bounces, deep.moving_bounces()), (8, 4));
        let all = Settings::from_json(&serde_json::json!({ "bounces": 8, "motion_bounces": 0 })).unwrap();
        assert_eq!((all.moving_bounces(), serde_json::to_value(all).unwrap()["motion_bounces"].clone()), (8, serde_json::json!(0)));
        assert_eq!(Settings::from_json(&serde_json::json!({ "bounces": 2 })).unwrap().moving_bounces(), 2, "fewer than the limit: as set");
        assert_eq!(all.trace_key(), deep.trace_key(), "not a setting of the still image");
        assert!(Settings::from_json(&serde_json::json!({ "mode": "path_trace" })).unwrap().motion_direct);
        let off = Settings::from_json(&serde_json::json!({ "motion_direct": false })).unwrap();
        assert!(!off.motion_direct);
        assert_eq!(serde_json::to_value(off).unwrap()["motion_direct"], serde_json::json!(false));
        assert_eq!(off.trace_key(), Settings::default().trace_key());
    }
}

//! Looks: one-click grades for the picture, made of the settings under them
//! (exposure, warmth, saturation, contrast, bloom). Each is a change from
//! the scene's own values, so a dark scene stays dark, and the first is the
//! scene's own again. Their tiles show the view itself in each look.

use super::{App, style};
use crate::settings::Settings;
use eframe::egui::{self, Color32, CornerRadius, Stroke, StrokeKind, Vec2};
use std::path::{Path, PathBuf};
use std::time::Instant;

pub struct Look {
    pub name: &'static str,
    pub tip: &'static str,
    /// times the scene's own; `warmth` is added to it
    exposure: f32,
    warmth: f32,
    saturation: f32,
    contrast: f32,
    bloom: f32,
}

pub const LOOKS: [Look; 6] = [
    Look { name: "Scene's own", tip: "The picture as the scene has it: every setting below back to what the scene was opened or last saved with.", exposure: 1.0, warmth: 0.0, saturation: 1.0, contrast: 1.0, bloom: 1.0 },
    Look { name: "Vivid", tip: "Stronger colours and a little more contrast.", exposure: 1.05, warmth: 0.0, saturation: 1.3, contrast: 1.12, bloom: 1.0 },
    Look { name: "Golden", tip: "The warmth of late afternoon, with more glow round bright light.", exposure: 1.05, warmth: 0.45, saturation: 1.08, contrast: 1.04, bloom: 1.5 },
    Look { name: "Cold", tip: "Bluer and quieter, as under an overcast sky.", exposure: 0.98, warmth: -0.45, saturation: 0.85, contrast: 1.08, bloom: 0.8 },
    Look { name: "Dream", tip: "Soft: less contrast, a lot of glow.", exposure: 1.12, warmth: 0.12, saturation: 0.94, contrast: 0.88, bloom: 3.0 },
    Look { name: "Noir", tip: "Black and white, hard.", exposure: 1.0, warmth: 0.0, saturation: 0.0, contrast: 1.35, bloom: 0.8 },
];

impl Look {
    /// This look over the scene's `own` settings, put into `s`: the picture's
    /// settings alone, nothing of how it is traced.
    pub fn apply(&self, own: &Settings, s: &mut Settings) {
        s.exposure = (own.exposure * self.exposure).clamp(0.05, 16.0);
        s.warmth = (own.warmth + self.warmth).clamp(-1.0, 1.0);
        s.saturation = (own.saturation * self.saturation).clamp(0.0, 2.0);
        s.contrast = (own.contrast * self.contrast).clamp(0.5, 2.0);
        s.bloom_strength = (own.bloom_strength * self.bloom).clamp(0.0, 8.0);
        s.bloom_threshold = own.bloom_threshold;
        s.bloom = own.bloom;
        s.tonemap = own.tonemap;
        s.highlight_hue = own.highlight_hue;
        s.vignette = own.vignette;
        s.edge_aa = own.edge_aa;
    }

    /// Whether `s` is this look over `own`.
    pub fn is_on(&self, own: &Settings, s: &Settings) -> bool {
        let mut t = *s;
        self.apply(own, &mut t);
        let near = |a: f32, b: f32| (a - b).abs() < 1e-3 * b.abs().max(1.0);
        near(t.exposure, s.exposure)
            && near(t.warmth, s.warmth)
            && near(t.saturation, s.saturation)
            && near(t.contrast, s.contrast)
            && near(t.bloom_strength, s.bloom_strength)
            && near(t.bloom_threshold, s.bloom_threshold)
            && near(t.highlight_hue, s.highlight_hue)
            && (t.bloom, t.tonemap, t.vignette, t.edge_aa) == (s.bloom, s.tonemap, s.vignette, s.edge_aa)
    }

    /// A colour of the picture (as the screen has it) as it would be in this
    /// look: near enough for a tile (the glow is left out).
    fn grade(&self, c: Color32) -> Color32 {
        // (the picture's gamma is a square root; the warmth's stops are the
        // post pass's)
        let stops = self.warmth * 0.4;
        let gain = [self.exposure * stops.exp2(), self.exposure, self.exposure * (-stops).exp2()];
        let v = [c.r(), c.g(), c.b()];
        let lin: [f32; 3] = std::array::from_fn(|i| (v[i] as f32 / 255.0 * gain[i].sqrt()).min(1.0));
        let grey = lin[0] * 0.2126 + lin[1] * 0.7152 + lin[2] * 0.0722;
        let out = lin.map(|x| (((grey + (x - grey) * self.saturation) - 0.5) * self.contrast + 0.5).clamp(0.0, 1.0));
        Color32::from_rgb((out[0] * 255.0) as u8, (out[1] * 255.0) as u8, (out[2] * 255.0) as u8)
    }
}

/// A look saved into a scene's file: the settings saved, and the scene's own
/// under them. The file has only the first (a field for the rest would be
/// one that older builds refuse the file for), so the pair is kept beside
/// the preferences, and counts for as long as the file has those settings.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Under {
    saved: Settings,
    own: Settings,
}

/// Whether two are the same picture (however it is traced).
fn same_picture(a: &Settings, b: &Settings) -> bool {
    LOOKS[0].is_on(a, b)
}

/// Which of the picture's settings the Look section's sliders changed, as
/// the panel calls it (the first, of several).
pub fn changed(a: &Settings, b: &Settings) -> Option<&'static str> {
    [
        ("exposure", a.exposure != b.exposure),
        ("tone map", a.tonemap != b.tonemap),
        ("highlight colour", a.highlight_hue != b.highlight_hue),
        ("saturation", a.saturation != b.saturation),
        ("contrast", a.contrast != b.contrast),
        ("warmth", a.warmth != b.warmth),
        ("bloom", a.bloom != b.bloom),
        ("bloom strength", a.bloom_strength != b.bloom_strength),
        ("bloom threshold", a.bloom_threshold != b.bloom_threshold),
        ("edge smoothing", a.edge_aa != b.edge_aa),
        ("vignette", a.vignette != b.vignette),
    ]
    .into_iter()
    .find_map(|(name, is)| is.then_some(name))
}

/// What is kept with a copy of a scene's unsaved edits (recover.rs), whose
/// file has the picture's settings as they were and no word of what they
/// were before: the look under them, and the settings made by hand before a
/// look. Without it, a look put on and not saved was all there was to go
/// back to after a recovery.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Aside {
    under: Option<Under>,
    before: Option<Settings>,
}

impl Aside {
    /// Of a copy kept at `copy`, if anything was.
    pub fn read(copy: &Path) -> Option<Aside> {
        serde_json::from_str(&std::fs::read_to_string(super::recover::beside(copy)).ok()?).ok()
    }
}

/// Where the pairs are, by the scenes' whole paths.
pub fn file() -> PathBuf {
    super::config::Config::path().with_file_name("looks.json")
}

type Kept = std::collections::BTreeMap<String, serde_json::Value>;

fn kept(file: &Path) -> Kept {
    std::fs::read_to_string(file).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

fn whole(scene: &Path) -> String {
    std::fs::canonicalize(scene).unwrap_or_else(|_| scene.to_path_buf()).to_string_lossy().into_owned()
}

pub fn recall(file: &Path, scene: &Path) -> Option<Under> {
    serde_json::from_value(kept(file).remove(&whole(scene))?).ok()
}

/// `scene` was saved, with a look or (None) without.
pub fn remember(file: &Path, scene: &Path, under: Option<Under>) {
    let mut all = kept(file);
    let was = all.remove(&whole(scene));
    if under.is_none() && was.is_none() {
        return;
    }
    all.retain(|path, _| Path::new(path).exists());
    if let Some(v) = under.and_then(|u| serde_json::to_value(u).ok()) {
        all.insert(whole(scene), v);
    }
    // (written aside and renamed; a failure loses a way back, no scene)
    let part = file.with_extension("json.part");
    if let Ok(t) = serde_json::to_string_pretty(&all)
        && std::fs::write(&part, t + "\n").is_ok()
    {
        let _ = std::fs::rename(&part, file);
    }
}

const TILE: [usize; 2] = [96, 54];

/// The tiles' pictures: the view in the scene's own look, made small, and in
/// each look.
#[derive(Default)]
pub struct Tiles {
    textures: Vec<egui::TextureHandle>,
    /// the image they are of, and when they were made
    serial: u64,
    made: Option<Instant>,
}

/// The picture `img` made small, cropped to the tiles' shape: a few samples a
/// pixel, enough to know the view by.
fn shrink(img: &egui::ColorImage) -> egui::ColorImage {
    let [w, h] = img.size;
    let [tw, th] = TILE;
    let k = (w as f32 / tw as f32).min(h as f32 / th as f32);
    let (x0, y0) = ((w as f32 - tw as f32 * k) * 0.5, (h as f32 - th as f32 * k) * 0.5);
    let mut out = Vec::with_capacity(tw * th);
    for y in 0..th {
        for x in 0..tw {
            let mut sum = [0u32; 3];
            for (dx, dy) in [(0.2, 0.3), (0.7, 0.2), (0.3, 0.8), (0.8, 0.7)] {
                let px = ((x0 + (x as f32 + dx) * k) as usize).min(w - 1);
                let py = ((y0 + (y as f32 + dy) * k) as usize).min(h - 1);
                let c = img.pixels[py * w + px];
                sum = [sum[0] + c.r() as u32, sum[1] + c.g() as u32, sum[2] + c.b() as u32];
            }
            out.push(Color32::from_rgb((sum[0] / 4) as u8, (sum[1] / 4) as u8, (sum[2] / 4) as u8));
        }
    }
    egui::ColorImage::new(TILE, out)
}

impl App {
    /// The picture's settings as the scene has them (opened or last saved),
    /// under the look it was saved in, if it was.
    pub(super) fn own_settings(&self) -> Settings {
        let mut s = crate::initial_settings(&self.scene, None).unwrap_or_default();
        if let Some(u) = &self.desk.under
            && same_picture(&u.saved, &s)
        {
            LOOKS[0].apply(&u.own, &mut s);
        }
        s
    }

    /// What is to be kept of the scene's own settings as it is saved now:
    /// those under a look, where one is on.
    pub(super) fn under_look(&self) -> Option<Under> {
        let own = self.own_settings();
        (LOOKS.iter().position(|l| l.is_on(&own, &self.settings))? > 0).then_some(Under { saved: self.settings, own })
    }

    /// What is to be kept with a copy of the unsaved edits, if there is
    /// anything to go back to: the scene's own look under the one it has
    /// now, however that was made, and what was set by hand before it.
    pub(super) fn aside(&self) -> Option<Aside> {
        let own = self.own_settings();
        let under = (!same_picture(&own, &self.settings)).then_some(Under { saved: self.settings, own });
        (under.is_some() || self.desk.before.is_some()).then_some(Aside { under, before: self.desk.before })
    }

    /// A copy of the scene's unsaved edits is recovered: what was kept with
    /// it (none, by an older build or with no look on: what is known of the
    /// scene's file).
    pub(super) fn take_aside(&mut self, aside: Option<Aside>) {
        (self.desk.under, self.desk.before) = match aside {
            Some(a) => (a.under, a.before),
            None => (recall(&file(), &self.path), None),
        };
    }

    pub(super) fn set_look(&mut self, i: usize) {
        let own = self.own_settings();
        // (settings made by hand: the tile "Before" brings them back)
        if !LOOKS.iter().any(|l| l.is_on(&own, &self.settings)) {
            self.desk.before = Some(self.settings);
        }
        let was = self.settings;
        LOOKS[i].apply(&own, &mut self.settings);
        let name = LOOKS[i].name.to_lowercase();
        if !same_picture(&was, &self.settings) {
            self.doc.picture(&if i == 0 { "back to the scene's own look".into() } else { format!("the {name} look") }, was);
        }
        self.say(format!("look: {name}"));
    }

    /// The looks as tiles, three to a row.
    pub(super) fn look_tiles(&mut self, ui: &mut egui::Ui) {
        let own = self.own_settings();
        let on = LOOKS.iter().position(|l| l.is_on(&own, &self.settings));
        // of the view in the scene's own look (graded, there is no telling
        // what it was: the tiles keep the last picture that was not), twice a
        // second at most
        let due = self.desk.tiles.made.is_none_or(|t| t.elapsed().as_secs_f32() > 0.5) && self.desk.tiles.serial != self.shown_serial;
        if (on == Some(0) || self.desk.tiles.textures.is_empty())
            && due
            && let Some(img) = &self.shown
            && img.size[0] >= 8
            && img.size[1] >= 8
        {
            let small = shrink(img);
            let tiles = &mut self.desk.tiles;
            for (i, l) in LOOKS.iter().enumerate() {
                let img = if i == 0 { small.clone() } else { egui::ColorImage::new(TILE, small.pixels.iter().map(|&c| l.grade(c)).collect()) };
                match tiles.textures.get_mut(i) {
                    Some(t) => t.set(img, egui::TextureOptions::LINEAR),
                    None => tiles.textures.push(ui.ctx().load_texture(format!("look {i}"), img, egui::TextureOptions::LINEAR)),
                }
            }
            tiles.serial = self.shown_serial;
            tiles.made = Some(Instant::now());
        }
        let mut pick = None;
        let gap = 6.0;
        let w = ((ui.available_width() - 2.0 * gap - 2.0) / 3.0).clamp(56.0, 150.0).floor();
        let size = Vec2::new(w, (w * 9.0 / 16.0).round());
        egui::Grid::new("looks").spacing([gap, 7.0]).min_col_width(0.0).show(ui, |ui| {
            for (i, l) in LOOKS.iter().enumerate() {
                let (rect, resp) = ui.allocate_exact_size(size + Vec2::new(0.0, 17.0), egui::Sense::click());
                resp.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::Button, true, on == Some(i), l.name));
                let img = egui::Rect::from_min_size(rect.min, size);
                super::script::mark(ui.ctx(), l.name, img);
                let v = ui.visuals();
                match self.desk.tiles.textures.get(i) {
                    Some(t) => egui::Image::new(t).corner_radius(CornerRadius::same(3)).paint_at(ui, img),
                    None => {
                        ui.painter().rect_filled(img, CornerRadius::same(3), v.extreme_bg_color);
                    }
                }
                let line = if on == Some(i) {
                    Stroke::new(2.0, style::ACCENT)
                } else if resp.hovered() {
                    Stroke::new(1.0, Color32::from_gray(170))
                } else {
                    Stroke::new(1.0, Color32::from_white_alpha(18))
                };
                ui.painter().rect_stroke(img, CornerRadius::same(3), line, StrokeKind::Inside);
                let col = if on == Some(i) { v.strong_text_color() } else { v.text_color() };
                ui.painter().text(img.center_bottom() + Vec2::new(0.0, 3.0), egui::Align2::CENTER_TOP, l.name, egui::FontId::proportional(11.5), col);
                if resp.on_hover_text(l.tip).clicked() {
                    pick = Some(i);
                }
                if i % 3 == 2 {
                    ui.end_row();
                }
            }
        });
        if let Some(i) = pick {
            self.set_look(i);
        }
        if let Some(b) = self.desk.before
            && !same_picture(&b, &self.settings)
        {
            let r = ui.button("Back to before the look").on_hover_text("The picture as you had set it by hand, before a look took its place.");
            super::script::mark(ui.ctx(), "Before", r.rect);
            if r.clicked() {
                self.doc.picture("back to before the look", self.settings);
                LOOKS[0].apply(&b, &mut self.settings);
                self.say("look: as you had it before");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The first look is the way back from any other, and from sliders moved
    /// by hand; nothing of how the picture is traced changes.
    #[test]
    fn the_scenes_own_is_the_way_back() {
        let own = Settings { exposure: 2.5, warmth: 0.2, contrast: 1.1, bloom_threshold: 6.0, bounces: 7, ..Settings::default() };
        for l in &LOOKS[1..] {
            let mut s = own;
            l.apply(&own, &mut s);
            assert!(l.is_on(&own, &s) && !LOOKS[0].is_on(&own, &s), "{}", l.name);
            assert_eq!(s.trace_key(), own.trace_key(), "{}", l.name);
            s.bloom_threshold = 1.0;
            s.vignette = false;
            LOOKS[0].apply(&own, &mut s);
            assert_eq!(s, own, "{}", l.name);
        }
    }

    /// What was under a look comes back with the file, and is gone once the
    /// file is saved without one.
    #[test]
    fn the_scenes_own_is_kept_beside_a_saved_look() {
        let dir = std::env::temp_dir().join(format!("ray-looks-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (file, scene) = (dir.join("looks.json"), dir.join("a.json"));
        std::fs::write(&scene, "{}").unwrap();
        let own = Settings { exposure: 1.7, ..Settings::default() };
        let mut saved = own;
        LOOKS[2].apply(&own, &mut saved);
        remember(&file, &scene, Some(Under { saved, own }));
        let u = recall(&file, &scene).unwrap();
        assert!(same_picture(&u.own, &own) && same_picture(&u.saved, &saved) && !same_picture(&u.saved, &own));
        assert!(LOOKS[2].is_on(&u.own, &u.saved));
        assert_eq!(recall(&file, &dir.join("b.json")), None);
        remember(&file, &scene, None);
        assert_eq!(recall(&file, &scene), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A look put on and never saved, kept with the unsaved edits: read
    /// back, the scene's own is under it, and what was set by hand before it.
    #[test]
    fn a_look_not_saved_is_kept_with_the_edits() {
        let dir = std::env::temp_dir().join(format!("ray-aside-{}", std::process::id()));
        let (scene, own) = (Path::new("/somewhere/a.json"), Settings { exposure: 1.7, ..Settings::default() });
        let by_hand = Settings { exposure: 0.4, ..own };
        let mut on = own;
        LOOKS[5].apply(&own, &mut on);
        let a = Aside { under: Some(Under { saved: on, own }), before: Some(by_hand) };
        let held = || super::super::recover::Held::of(&dir, scene);
        held().mine().write(1, "{}", serde_json::to_string(&a).ok().as_deref()).unwrap();
        let (copy, _) = held().left().remove(0);
        let back = Aside::read(&copy).unwrap();
        assert!(same_picture(&back.under.unwrap().own, &own) && same_picture(&back.under.unwrap().saved, &on) && same_picture(&back.before.unwrap(), &by_hand));
        assert_eq!(Aside::read(Path::new("/nowhere/b.json")), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Every setting a look changes has its name in the undo history.
    #[test]
    fn what_a_slider_changed_is_named() {
        let own = Settings::default();
        assert_eq!(changed(&own, &own), None);
        assert_eq!(changed(&own, &Settings { warmth: 0.3, ..own }), Some("warmth"));
        for l in &LOOKS[1..] {
            let mut s = own;
            l.apply(&own, &mut s);
            assert!(changed(&own, &s).is_some(), "{}", l.name);
        }
        for s in [Settings { edge_aa: !own.edge_aa, ..own }, Settings { bloom_threshold: 9.0, ..own }, Settings { highlight_hue: 0.123, ..own }] {
            assert!(!same_picture(&own, &s) && changed(&own, &s).is_some());
        }
    }

    #[test]
    fn grades_do_what_they_say() {
        let c = Color32::from_rgb(160, 120, 80);
        let noir = LOOKS[5].grade(c);
        assert!(noir.r() == noir.g() && noir.g() == noir.b());
        let golden = LOOKS[2].grade(c);
        assert!(golden.r() > c.r() && golden.b() < c.b());
        assert_eq!(LOOKS[0].grade(c), c);
    }

    #[test]
    fn a_picture_shrinks_whatever_its_shape() {
        for size in [[8, 8], [1920, 300], [100, 900]] {
            let img = egui::ColorImage::new(size, vec![Color32::from_rgb(10, 20, 30); size[0] * size[1]]);
            let s = shrink(&img);
            assert_eq!((s.size, s.pixels[0]), (TILE, Color32::from_rgb(10, 20, 30)));
        }
    }
}

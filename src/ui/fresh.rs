//! The first minutes: a scene begun from nothing (File > New scene), and
//! what the scene panel says while nothing is selected.

use super::browser::FileDialog;
use super::{App, recover, style};
use eframe::egui;
use std::path::{Path, PathBuf};
use std::time::Instant;

/// A floor under a clear sky, the camera at a standing height looking at the
/// middle of it: there shapes that are added land in the view, on something.
pub fn scene() -> serde_json::Value {
    serde_json::json!({
        "camera": { "position": [0, 2, 5.5], "look_at": [0, 0.45, 0], "fov": 55, "speed": 4 },
        "environment": { "preset": "golden", "sun_azimuth": -40, "sun_elevation": 38, "fog_density": 0.002, "clouds": 0.2 },
        "render": { "exposure": 0.75 },
        "objects": [super::floor([0.0, 0.0])]
    })
}

/// A name for it that no file in `dir` has.
pub fn path(dir: &Path) -> PathBuf {
    dir.join(super::materials::free_name("untitled", |n| dir.join(format!("{n}.json")).exists()) + ".json")
}

/// The folder that goes with `scene`: its own, or ray's saves, or where
/// there are none, here.
pub fn folder(scene: &Path) -> PathBuf {
    let saves = || Path::new(if Path::new("saves").is_dir() { "saves" } else { "." });
    scene.parent().filter(|d| d.is_dir()).unwrap_or_else(saves).to_path_buf()
}

/// Whether `scene` has a name that `path` gives.
pub fn shows(scene: &Path) -> bool {
    let stem = scene.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    stem.strip_prefix("untitled").is_some_and(|n| n.is_empty() || n.strip_prefix(' ').is_some_and(|n| n.parse::<u32>().is_ok()))
}

/// A scene that was left unsaved, and has no file.
pub struct Left {
    pub copy: recover::Kept,
    /// the file it had, where it had one: it is gone
    pub had: Option<PathBuf>,
    objects: usize,
    /// its objects by name, to tell it from the others (the first of them)
    holds: String,
}

/// What recovering one does (the palette's entries, the menu's).
pub const LEFT: &str = "This scene was left unsaved, and has no file: it never had one, or it is gone (deleted, or moved). It comes back as it was then, still without a file: Save asks for its name.";

/// The menu that has them all.
pub const MENU: &str = "Unsaved scenes without a file";

impl Left {
    fn read((copy, had): (recover::Kept, Option<PathBuf>)) -> Left {
        let v = crate::scene::read_doc(&copy.0).map(|(v, _)| v).unwrap_or_default();
        let list = v.get("objects").and_then(|o| o.as_array()).map(Vec::as_slice).unwrap_or_default();
        let name = |o: &serde_json::Value| ["name", "type"].iter().find_map(|k| Some(o.get(k)?.as_str()?.to_string()));
        let mut holds: Vec<String> = list.iter().filter_map(name).take(8).collect();
        if list.len() > holds.len() {
            holds.push("...".into());
        }
        Left { objects: list.len(), holds: holds.join(", "), copy, had }
    }

    /// The scenes `found`, of which `was` has those that were read before: a
    /// copy is read again only when it has been written anew. (The menu looks
    /// once a second while it is open, and a scene may be megabytes.)
    fn all(mut was: Vec<Left>, found: Vec<(recover::Kept, Option<PathBuf>)>) -> Vec<Left> {
        let known = |(copy, had): (recover::Kept, Option<PathBuf>)| match was.iter().position(|l| l.copy == copy) {
            Some(i) => Left { had, ..was.swap_remove(i) },
            None => Left::read((copy, had)),
        };
        found.into_iter().map(known).collect()
    }

    /// Which it is, in a few words.
    pub fn says(&self) -> String {
        let name = self.had.as_deref().and_then(Path::file_name).map(|n| format!("{}: ", n.to_string_lossy())).unwrap_or_default();
        format!("{name}{} object{}, {}", self.objects, if self.objects == 1 { "" } else { "s" }, recover::ago(self.copy.1))
    }

    /// What it holds and what became of its file, for its tooltips.
    fn about(&self) -> String {
        match &self.had {
            None => format!("{}\n\nIt was never saved.", self.holds),
            Some(f) if f.is_absolute() => format!("{}\n\nIts file is gone: {}", self.holds, f.display()),
            Some(f) => format!("{}\n\nIts file, {}, is not one that ray opened of late. (An older ray kept this, which did not note where it was: if it is there still, open it, and its unsaved edits are offered.)", self.holds, f.display()),
        }
    }
}

/// Where ray's own scenes are, for `ray` typed in some other folder: the
/// checkout the program was built in.
pub fn home() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    exe.ancestors().skip(1).find(|d| d.join("saves").is_dir() && d.join("library").is_dir()).map(PathBuf::from)
}

/// The shapes a click away while the scene has only its ground.
const FIRST: [&str; 5] = ["sphere", "box", "cylinder", "cone", "torus"];

/// What the mouse and the keys do in the view, in a few words (Help >
/// Controls has it all).
const HANDS: [(&str, &str); 7] = [
    ("Click", "select an object"),
    ("Shift + click", "select one more"),
    ("Drag an object", "pick it up, let go to drop it"),
    ("Drag elsewhere", "look around"),
    ("Wheel, W A S D", "move"),
    ("Tab", "walk around inside the scene"),
    ("Ctrl+K", "find any command or shape"),
];

impl App {
    /// File > New scene (asked for twice over unsaved edits). It has no file
    /// until it is saved, which asks for its name.
    pub(super) fn new_scene(&mut self) {
        let armed = self.desk.new_armed.take().is_some_and(|t| t.elapsed().as_secs_f32() < 4.0);
        if self.doc.dirty && !armed {
            self.desk.new_armed = Some(Instant::now());
            self.say("unsaved edits: New scene again to leave them");
            return;
        }
        match self.open_doc(path(&folder(&self.path)), None, recover::Held::new(&recover::dir()), scene(), None) {
            Ok(()) => self.file_dialog = None,
            Err(e) => self.say(format!("new scene failed: {e}")),
        }
    }

    /// Save, by hand: a scene that has no file yet is asked for its name.
    pub(super) fn save_by_hand(&mut self) {
        if self.untitled() {
            self.file_dialog = Some(FileDialog::new(true, &self.path));
        } else {
            // (how it went is said on screen)
            let _ = self.save();
        }
    }

    /// Whether the scene in hand has no file yet. (Its name is one it shows:
    /// a file that has it is another scene's.)
    pub(super) fn untitled(&self) -> bool {
        self.desk.held.unnamed()
    }

    /// Looks again for scenes without a file that were left unsaved: this
    /// run's, and other runs' as they end.
    pub(super) fn find_left(&mut self) {
        // (the files there are, as far as this one knows of them)
        let known = || {
            let beside = std::fs::read_dir(folder(&self.path)).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "json"));
            self.config.recent.iter().map(PathBuf::from).chain(beside).collect()
        };
        let found = recover::without_file(&recover::dir(), known);
        self.desk.left = Left::all(std::mem::take(&mut self.desk.left), found);
        self.desk.looked = Some(Instant::now());
    }

    /// Whether the kept copy `copy` was to be discarded a moment ago already:
    /// it is asked for twice, of the same one.
    pub(super) fn asked_before(&mut self, copy: &Path) -> bool {
        // (time enough to open the menu again)
        let again = self.desk.away_armed.take().is_some_and(|(c, t)| c == copy && t.elapsed().as_secs_f32() < 8.0);
        if !again {
            self.desk.away_armed = Some((copy.to_path_buf(), Instant::now()));
        }
        again
    }

    /// File > Unsaved scenes without a file: every one of them, to go on with
    /// or to be rid of.
    pub(super) fn left_menu(&mut self, ui: &mut egui::Ui) {
        // (the menu is drawn anew each frame it is open)
        if self.desk.looked.is_none_or(|t| t.elapsed().as_secs_f32() > 1.0) {
            self.find_left();
        }
        if self.desk.left.is_empty() {
            return;
        }
        let (mut back, mut away) = (None, None);
        // (it stays open: there may be several to be rid of, and what asks
        // is answered by a second click)
        let stays = egui::containers::menu::MenuConfig::new().close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
        let title = format!("{MENU} ({})", self.desk.left.len());
        let (menu, _) = egui::containers::menu::SubMenuButton::new(title).config(stays).ui(ui, |ui| {
            egui::ScrollArea::vertical().max_height(400.0).show(ui, |ui| {
                for l in &self.desk.left {
                    ui.horizontal(|ui| {
                        let r = ui.button(l.says()).on_hover_text(format!("{} It comes back as it was then, still without a file: Save asks for its name.", l.about()));
                        super::script::mark(ui.ctx(), &format!("left {}", l.objects), r.rect);
                        if r.clicked() {
                            back = Some(l.copy.clone());
                        }
                        let r = ui.button("Discard").on_hover_text(format!("{}\n\nThis scene is not wanted: remove it (it asks a second time). There is no other copy.", l.about()));
                        super::script::mark(ui.ctx(), &format!("discard {}", l.objects), r.rect);
                        if r.clicked() {
                            away = Some(l.copy.0.clone());
                        }
                    });
                }
            });
        });
        super::script::mark(ui.ctx(), MENU, menu.rect);
        if let Some(copy) = back {
            // (over unsaved edits it asks)
            if self.recover(copy).is_ok() {
                ui.close();
            }
        }
        if let Some(copy) = away {
            // (the second click is to be on the same scene: with one gone,
            // the next is where it was)
            if !self.asked_before(&copy) {
                self.say(if recover::older(&copy) { "an older ray kept that scene, and may have it open yet: Discard again to remove it" } else { "there is no other copy of that scene: Discard again to remove it" });
                return;
            }
            self.desk.held.discard(&copy);
            self.recovery = self.recovery.take().filter(|k| k.0 != copy).or_else(|| self.kept_of_it());
            self.find_left();
            if self.desk.left.is_empty() {
                ui.close();
            }
        }
    }

    /// Whether the scene is only its ground (or nothing at all).
    pub(super) fn bare(&self) -> bool {
        self.doc.objects().iter().all(|o| o.get("type").and_then(|t| t.as_str()).is_some_and(|t| matches!(t, "terrain" | "plane" | "water")))
    }

    /// The scene panel's lower half with nothing selected.
    pub(super) fn nothing_selected(&mut self, ui: &mut egui::Ui) {
        let weak = ui.visuals().weak_text_color();
        ui.add_space(2.0);
        if self.bare() {
            ui.label(egui::RichText::new("Only the ground so far. Add a shape:").color(weak));
            let mut add = None;
            ui.horizontal_wrapped(|ui| {
                for ty in FIRST {
                    let r = ui.button(ty).on_hover_text("Put one in the middle of the view: it drops onto what is there.");
                    super::script::mark(ui.ctx(), ty, r.rect);
                    if r.clicked() {
                        add = Some(ty);
                    }
                }
            });
            if let Some(ty) = add {
                self.add_object(ty);
            }
            ui.label(egui::RichText::new("+ Add, above, has the rest.").color(weak));
        } else {
            ui.label(egui::RichText::new("Click an object in the view or in the list to see and edit its parameters.").color(weak));
        }
        ui.add_space(10.0);
        ui.label(egui::RichText::new("In the view").font(style::strong(13.0)));
        egui::Grid::new("hands").num_columns(2).spacing([14.0, 4.0]).show(ui, |ui| {
            for (keys, does) in HANDS {
                ui.label(keys);
                ui.label(egui::RichText::new(does).color(weak));
                ui.end_row();
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene::{Scene, TerrainCache};

    /// The new scene compiles whole, there is a floor in the middle of its
    /// view for what is added to land on, and the shapes offered are shapes.
    #[test]
    fn a_new_scene_has_a_floor_in_view() {
        let s = Scene::from_value(&scene(), &mut TerrainCache::default()).unwrap();
        assert!(s.problems.is_empty(), "{:?}", s.problems);
        let settings = crate::initial_settings(&s, None).unwrap();
        let mut c = crate::start_camera(&s);
        c.setup(320, 180);
        let hit = crate::render::pick_ray(&s, &c, &settings, c.pos, c.basis()[0]).expect("the floor");
        assert!(hit.t > 3.0 && hit.t < 20.0 && hit.normal.y > 0.99, "{} m, {:?}", hit.t, hit.normal);
        for ty in FIRST {
            assert!(super::super::schema::shape(ty).is_some(), "{ty}");
        }
    }

    /// `ray` typed anywhere finds the scenes of the checkout it was built in.
    #[test]
    fn its_own_folder_is_found() {
        let here = Path::new(env!("CARGO_MANIFEST_DIR"));
        // (not where the target folder is kept elsewhere)
        if std::env::current_exe().is_ok_and(|e| e.starts_with(here)) {
            assert_eq!(home().as_deref(), Some(here));
            assert!(here.join("saves/showcase.json").exists());
        }
    }

    /// The menu's list reads a copy once, until it is written anew.
    #[test]
    fn a_copy_left_is_read_once() {
        let dir = std::env::temp_dir().join(format!("ray-left-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let at = dir.join("a.json");
        let write = |objects: &str| std::fs::write(&at, format!(r#"{{ "objects": [{objects}] }}"#)).unwrap();
        let look = |was: Vec<Left>, when: u64| Left::all(was, vec![((at.clone(), std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(when)), None)]);
        write(r#"{ "type": "sphere" }"#);
        let was = look(Vec::new(), 1);
        assert_eq!((was[0].objects, was[0].holds.as_str()), (1, "sphere"));
        write(r#"{ "type": "sphere" }, { "name": "tall one", "type": "box" }"#);
        let was = look(was, 1);
        assert_eq!(was[0].objects, 1, "as it was read");
        let was = look(was, 2);
        assert_eq!((was[0].objects, was[0].holds.as_str()), (2, "sphere, tall one"));
        assert!(Left::all(was, Vec::new()).is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_new_scene_takes_no_files_name() {
        let dir = std::env::temp_dir().join(format!("ray-fresh-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(path(&dir), dir.join("untitled.json"));
        std::fs::write(dir.join("untitled.json"), "{}").unwrap();
        assert_eq!(path(&dir), dir.join("untitled 2.json"));
        assert!(shows(&dir.join("untitled.json")) && shows(&path(&dir)) && !shows(&dir.join("untitled house.json")));
        // the folder is one there is, for a bare name or one long gone
        assert_eq!(folder(&path(&dir)), dir);
        assert!(folder(Path::new("untitled.json")).is_dir() && folder(&dir.join("gone/a.json")).is_dir());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

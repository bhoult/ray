//! The first minutes: a scene begun from nothing (File > New scene), and
//! what the scene panel says while nothing is selected.

use super::browser::FileDialog;
use super::{App, style};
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
        let dir = self.path.parent().filter(|d| d.is_dir()).unwrap_or(Path::new("saves"));
        match self.open_doc(path(dir), scene(), None) {
            Ok(()) => self.file_dialog = None,
            Err(e) => self.say(format!("new scene failed: {e}")),
        }
    }

    /// Save, by hand: a scene that has no file yet is asked for its name.
    pub(super) fn save_by_hand(&mut self) {
        if self.desk.untitled {
            self.file_dialog = Some(FileDialog::new(true, &self.path));
        } else {
            // (how it went is said on screen)
            let _ = self.save();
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

    #[test]
    fn a_new_scene_takes_no_files_name() {
        let dir = std::env::temp_dir().join(format!("ray-fresh-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(path(&dir), dir.join("untitled.json"));
        std::fs::write(dir.join("untitled.json"), "{}").unwrap();
        assert_eq!(path(&dir), dir.join("untitled 2.json"));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

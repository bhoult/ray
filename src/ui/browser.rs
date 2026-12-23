//! The scene browser (File > Open, File > Save as, and at a start with no
//! scene named): the scenes of a folder as pictures, found by typing, with
//! the file's name or path to type below as before.

use super::icons::{self, Icon};
use super::thumbs::Thumb;
use super::{App, config, first_sentence, mtime, open_externally, still_entry, style};
use eframe::egui::{self, Color32, CornerRadius, Stroke, StrokeKind};
use std::path::PathBuf;
use std::time::SystemTime;

struct Entry {
    path: PathBuf,
    name: String,
    objects: usize,
    description: String,
    written: Option<SystemTime>,
}

/// The Open and Save as window: the scene files in a folder, and the name
/// typed or picked.
pub(super) struct FileDialog {
    save: bool,
    dir: PathBuf,
    name: String,
    search: String,
    files: Vec<Entry>,
    /// the folders in `dir`
    dirs: Vec<PathBuf>,
    /// Save as onto an existing file asks again
    confirm: bool,
    /// just opened: the search field takes the keys, the scene in hand is
    /// scrolled to
    fresh: bool,
}

/// Whether an entry has every word of `search` in its name or description.
fn matches(search: &str, name: &str, description: &str) -> bool {
    let (name, description) = (name.to_lowercase(), description.to_lowercase());
    search.to_lowercase().split_whitespace().all(|w| name.contains(w) || description.contains(w))
}

/// Cards to a row in `width`, and each one's width.
fn columns(width: f32, gap: f32) -> (usize, f32) {
    let n = (((width + gap) / (208.0 + gap)).floor() as usize).max(1);
    (n, ((width - gap * (n - 1) as f32) / n as f32).floor())
}

impl FileDialog {
    pub(super) fn new(save: bool, current: &std::path::Path) -> FileDialog {
        let dir = current.parent().filter(|d| d.is_dir()).map_or_else(|| PathBuf::from("saves"), PathBuf::from);
        let name = current.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let mut d = FileDialog { save, dir, name, search: String::new(), files: Vec::new(), dirs: Vec::new(), confirm: false, fresh: true };
        d.list();
        d
    }

    /// Reads the folder: its scenes (with their sizes and descriptions) and folders.
    fn list(&mut self) {
        let entries: Vec<PathBuf> = std::fs::read_dir(&self.dir).into_iter().flatten().flatten().map(|e| e.path()).collect();
        self.dirs = entries.iter().filter(|p| p.is_dir() && !p.file_name().is_some_and(|n| n.to_string_lossy().starts_with('.'))).cloned().collect();
        self.dirs.sort();
        self.files = entries
            .into_iter()
            .filter_map(|p| {
                let (objects, description) = match p.extension().and_then(|x| x.to_str()) {
                    Some("json") => {
                        let v: serde_json::Value = std::fs::read_to_string(&p).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
                        let n = v.get("objects").and_then(serde_json::Value::as_array).map_or(0, Vec::len);
                        (n, v.get("description").and_then(serde_json::Value::as_str).unwrap_or("").to_string())
                    }
                    // (screenshots open as the moment they were taken)
                    Some("png") if !self.save => still_entry(&p)?,
                    _ => return None,
                };
                let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                Some(Entry { name, objects, description, written: mtime(&p), path: p })
            })
            .collect();
        self.files.sort_by(|a, b| a.path.cmp(&b.path));
        self.confirm = false;
    }

    /// Into another folder.
    fn go(&mut self, dir: PathBuf) {
        self.dir = dir;
        self.search.clear();
        self.list();
    }

    /// The typed name as a path: in the folder unless it has one, with .json.
    fn target(&self) -> PathBuf {
        let mut p = PathBuf::from(self.name.trim());
        if p.extension().is_none() {
            p.set_extension("json");
        }
        if p.components().count() == 1 { self.dir.join(p) } else { p }
    }
}

/// A scene as a card: its picture, name, size and what it is.
fn card(ui: &mut egui::Ui, e: &Entry, tag: &str, thumb: &Thumb, size: egui::Vec2, on: bool) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(size, egui::Sense::click());
    resp.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::Button, true, on, &e.name));
    if !ui.is_rect_visible(rect) {
        return resp;
    }
    let v = ui.visuals();
    let lit = ui.ctx().animate_bool_responsive(resp.id.with("lit"), resp.hovered());
    let img = egui::Rect::from_min_size(rect.min, egui::vec2(size.x, (size.x * 9.0 / 16.0).round()));
    ui.painter().rect_filled(img, CornerRadius::same(4), v.extreme_bg_color);
    match thumb {
        Thumb::Here(t) => {
            let k = ui.ctx().animate_bool_with_time(resp.id.with("here"), true, 0.2);
            egui::Image::new(*t).corner_radius(CornerRadius::same(4)).tint(Color32::from_white_alpha((k * 255.0) as u8)).paint_at(ui, img);
        }
        Thumb::Coming => {
            // (three dots; it does not turn, so nothing keeps redrawing)
            for i in [-1.0, 0.0, 1.0] {
                ui.painter().circle_filled(img.center() + egui::vec2(i * 9.0, 0.0), 2.0, Color32::from_gray(80));
            }
        }
        Thumb::None => {
            ui.painter().text(img.center(), egui::Align2::CENTER_CENTER, "No picture: the scene does not compile", egui::FontId::proportional(11.5), v.weak_text_color());
        }
    }
    let line = if on { Stroke::new(2.0, style::ACCENT) } else { Stroke::new(1.0, Color32::from_white_alpha((14.0 + 90.0 * lit) as u8)) };
    ui.painter().rect_stroke(img, CornerRadius::same(4), line, StrokeKind::Inside);
    let p = ui.painter_at(rect);
    let left = rect.left() + 2.0;
    let side = p.layout_no_wrap(if tag.is_empty() { format!("{}", e.objects) } else { tag.to_string() }, egui::FontId::proportional(11.5), v.weak_text_color());
    let (sw, sh) = (side.size().x, side.size().y);
    let mut name = egui::text::LayoutJob::simple_singleline(e.name.trim_end_matches(".json").to_string(), style::strong(13.0), v.strong_text_color());
    name.wrap = egui::text::TextWrapping::truncate_at_width(size.x - sw - 14.0);
    let name = p.layout_job(name);
    let y = img.bottom() + 6.0;
    let mid = y + name.size().y * 0.5;
    p.galley(egui::pos2(left, y), name, v.strong_text_color());
    p.galley(egui::pos2(rect.right() - sw - 2.0, mid - sh * 0.5), side, v.weak_text_color());
    let mut text = egui::text::LayoutJob::simple(first_sentence(&e.description, 110), egui::FontId::proportional(11.5), v.weak_text_color(), size.x - 4.0);
    text.wrap.max_rows = 2;
    let text = p.layout_job(text);
    p.galley(egui::pos2(left, y + 19.0), text, v.weak_text_color());
    resp
}

impl App {
    /// The view is in use: thumbnails wait (a scene moving by itself behind
    /// the browser does not count, or they would never come).
    fn view_in_use(&self) -> bool {
        self.gesture.is_some() || self.game.is_some() || self.recorder.is_some() || self.steady.is_some() || !self.glides.is_empty() || !self.held.is_empty() || self.dolly != [0.0; 3]
    }

    pub(super) fn file_window(&mut self, ctx: &egui::Context) {
        if let Some(t) = &mut self.desk.thumbs {
            t.poll(ctx);
        }
        if self.file_dialog.is_none() {
            if let Some(t) = &self.desk.thumbs {
                t.rest(true);
            }
            return;
        }
        let in_use = self.view_in_use();
        let thumbs = self.desk.thumbs.get_or_insert_with(|| super::thumbs::Thumbs::new(ctx.clone()));
        thumbs.rest(in_use);
        // (the quick save slot is named as such in the list)
        let slot = std::fs::canonicalize(config::expand(&self.config.quick_save)).ok();
        let shots = config::expand(&self.config.screenshots);
        let dirty = self.doc.dirty;
        let here = self.path.clone();
        let Some(d) = &mut self.file_dialog else { return };
        let mut open = true;
        let (mut go, mut pick, mut cancel, mut into) = (false, None, false, None);
        let title = if d.save { "Save scene as" } else { "Open a scene" };
        let screen = ctx.content_rect();
        let size = egui::vec2((screen.width() - 120.0).clamp(420.0, 1130.0), (screen.height() - 200.0).clamp(320.0, 860.0));
        // (in the middle, its title and margins counted)
        let at = screen.center() - (size + egui::vec2(24.0, 71.0)) * 0.5;
        let had_focus = self.had_focus;
        egui::Window::new(title).id(egui::Id::new("scene browser")).open(&mut open).collapsible(false).resizable(true).default_size(size).default_pos(at).show(ctx, |ui| {
            // Esc in a field here closes the window at once
            if had_focus && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                cancel = true;
            }
            // up and down move the choice while the search has the keys
            let step = |k| ctx.input_mut(|i| i.count_and_consume_key(egui::Modifiers::NONE, k)) as i32;
            let mut by = if ui.memory(|m| m.focused()) == Some(egui::Id::new("browser search")) { (step(egui::Key::ArrowDown) - step(egui::Key::ArrowUp), true) } else { (0, false) };
            ui.horizontal(|ui| {
                let side = 26.0;
                let up = d.dir.parent().filter(|p| !p.as_os_str().is_empty()).map(PathBuf::from).or_else(|| std::fs::canonicalize(&d.dir).ok().and_then(|c| c.parent().map(PathBuf::from)));
                if ui.add_enabled_ui(up.is_some(), |ui| icons::tool(ui, Icon::Up, "Up", false, side)).inner.on_hover_text("The folder this one is in.").clicked() {
                    into = up;
                }
                if ui.button("saves").on_hover_text("The scenes that come with ray, and the quick save.").clicked() {
                    into = Some(PathBuf::from("saves"));
                }
                if !d.save && ui.button("screenshots").on_hover_text("Your screenshots (the folder in Preferences): open one to go back to the moment it shows.").clicked() {
                    let _ = std::fs::create_dir_all(&shots);
                    into = Some(shots.clone());
                }
                if icons::tool(ui, Icon::Folder, "Folder", false, side).on_hover_text(format!("Open {} on the desktop.", d.dir.display())).clicked() {
                    open_externally(&std::fs::canonicalize(&d.dir).unwrap_or(d.dir.clone()));
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let r = ui.add(egui::TextEdit::singleline(&mut d.search).id(egui::Id::new("browser search")).hint_text("Search names and descriptions").desired_width((ui.available_width() - 160.0).clamp(120.0, 300.0)).margin(egui::Margin::symmetric(7, 4)));
                    if d.fresh && !d.save {
                        r.request_focus();
                    }
                    if r.changed() {
                        // (the first found is the one Enter opens)
                        by = (0, false);
                        if let Some(e) = d.files.iter().find(|e| matches(&d.search, &e.name, &e.description)) {
                            d.name = e.name.clone();
                        }
                    }
                    if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                        go = true;
                    }
                    let (glass, _) = ui.allocate_exact_size(egui::Vec2::splat(15.0), egui::Sense::hover());
                    icons::paint(ui.painter(), glass, Icon::Search, ui.visuals().weak_text_color());
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        ui.add(egui::Label::new(egui::RichText::new(config::tilde(&d.dir)).color(ui.visuals().weak_text_color())).truncate());
                    });
                });
            });
            thumbs.nothing_shows();
            ui.add_space(6.0);
            let foot = 86.0;
            let list_h = (ui.available_height() - foot).max(120.0);
            egui::ScrollArea::vertical().max_height(list_h).min_scrolled_height(list_h).auto_shrink([false, false]).show(ui, |ui| {
                if !d.dirs.is_empty() && d.search.trim().is_empty() {
                    ui.horizontal_wrapped(|ui| {
                        for p in &d.dirs {
                            let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                            if icons::button(ui, Icon::Folder, &name, false).on_hover_text("Open this folder.").clicked() {
                                into = Some(p.clone());
                            }
                        }
                    });
                    ui.add_space(6.0);
                }
                let found: Vec<&Entry> = d.files.iter().filter(|e| matches(&d.search, &e.name, &e.description)).collect();
                if found.is_empty() {
                    ui.add_space(24.0);
                    ui.vertical_centered(|ui| {
                        let say = if d.files.is_empty() { "No scenes in this folder. Go up, or to saves, for others.".to_string() } else { format!("No scene here has \u{201c}{}\u{201d} in its name or description.", d.search.trim()) };
                        ui.label(egui::RichText::new(say).color(ui.visuals().weak_text_color()));
                    });
                }
                let gap = 14.0;
                let (n, w) = columns(ui.available_width() - 12.0, gap);
                let at = found.iter().position(|e| e.name == d.name);
                let mut reveal = d.fresh;
                if by.0 != 0 && !found.is_empty() {
                    let to = at.map_or(0, |a| (a as i32 + by.0 * n as i32).clamp(0, found.len() as i32 - 1) as usize);
                    d.name = found[to].name.clone();
                    d.confirm = false;
                    reveal = true;
                }
                ui.spacing_mut().item_spacing = egui::vec2(gap, 12.0);
                let size = egui::vec2(w, (w * 9.0 / 16.0).round() + 60.0);
                for row in found.chunks(n) {
                    ui.horizontal(|ui| {
                        for e in row {
                            // (only what is scrolled to is asked for)
                            let shows = ui.is_rect_visible(egui::Rect::from_min_size(ui.cursor().min, size));
                            let thumb = if shows { thumbs.get(&e.path, e.written) } else { Thumb::Coming };
                            let tag = if slot.is_some() && std::fs::canonicalize(&e.path).ok() == slot {
                                "quick save, F9"
                            } else if e.path == here {
                                "open now"
                            } else {
                                ""
                            };
                            let on = d.name == e.name;
                            let r = card(ui, e, tag, &thumb, size, on);
                            if on && reveal {
                                r.scroll_to_me(Some(egui::Align::Center));
                            }
                            if r.clicked() {
                                d.name = e.name.clone();
                                d.confirm = false;
                            }
                            if r.double_clicked() {
                                pick = Some(e.path.clone());
                            }
                            r.on_hover_ui(|ui| {
                                ui.set_max_width(380.0);
                                ui.label(egui::RichText::new(format!("{}, {} object{}", e.name, e.objects, if e.objects == 1 { "" } else { "s" })).font(style::strong(13.0)));
                                if !e.description.is_empty() {
                                    ui.label(e.description.as_str());
                                }
                            });
                        }
                    });
                }
            });
            ui.add_space(6.0);
            let exists = d.target().exists();
            ui.horizontal(|ui| {
                ui.label("File");
                let r = ui.add(egui::TextEdit::singleline(&mut d.name).desired_width(320.0).hint_text("name.json, or a path").margin(egui::Margin::symmetric(7, 4)));
                if d.fresh && d.save {
                    r.request_focus();
                }
                if r.changed() {
                    d.confirm = false;
                }
                if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    go = true;
                }
                let label = if d.save { if d.confirm { "Replace" } else { "Save" } } else { "Open" };
                if ui.add_enabled_ui(!d.name.trim().is_empty() && (d.save || exists), |ui| style::primary(ui, label)).inner.clicked() {
                    go = true;
                }
                if ui.button("Cancel").on_hover_text("Close this window (Esc).").clicked() {
                    cancel = true;
                }
            });
            if d.save && d.confirm {
                ui.colored_label(style::WARN, format!("{} exists. Replace writes over it.", d.target().display()));
            } else if !d.save && dirty {
                ui.colored_label(style::WARN, "Opening another scene loses this one's unsaved edits.");
            } else {
                style::note(ui, if d.save { "The scene, its camera and render settings go into the file." } else { "Double-click a scene to open it. Screenshots open as the moment they show." });
            }
            d.fresh = false;
        });
        if let Some(dir) = into {
            d.go(dir);
        }
        let target = d.target();
        let (save, confirm) = (d.save, d.confirm);
        if !open || cancel {
            self.file_dialog = None;
            return;
        }
        if let Some(p) = pick.filter(|_| !save) {
            go = true;
            self.file_dialog.as_mut().unwrap().name = p.to_string_lossy().into_owned();
        }
        if !go {
            return;
        }
        if save {
            // replacing another file takes a second click
            if target.exists() && target != self.path && !confirm {
                self.file_dialog.as_mut().unwrap().confirm = true;
                return;
            }
            // (a failed save keeps the window open, to try another name)
            if self.save_as(target).is_ok() {
                self.file_dialog = None;
            }
        } else {
            let target = self.file_dialog.as_ref().map(FileDialog::target).unwrap_or(target);
            match self.open(target) {
                Ok(()) => self.file_dialog = None,
                Err(e) => self.say(format!("open failed: {e}")),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_search_finds_every_word_anywhere() {
        assert!(matches("", "a.json", ""));
        assert!(matches("glass sunset", "glass.json", "A chess set at Sunset"));
        assert!(!matches("glass dawn", "glass.json", "A chess set at Sunset"));
    }

    #[test]
    fn cards_fill_the_width() {
        for w in [100.0, 420.0, 900.0, 1100.0] {
            let (n, c) = columns(w, 14.0);
            assert!(n >= 1 && c * n as f32 + 14.0 * (n - 1) as f32 <= w + 0.01, "{w}: {n} of {c}");
        }
        assert_eq!(columns(1100.0, 14.0).0, 5);
    }

    /// The scenes of a folder and the folders in it; nothing else.
    #[test]
    fn a_folder_is_listed() {
        let dir = std::env::temp_dir().join(format!("ray-browser-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("more")).unwrap();
        std::fs::write(dir.join("b.json"), r#"{ "description": "Two balls.", "objects": [{}, {}] }"#).unwrap();
        std::fs::write(dir.join("a.json"), "{ broken").unwrap();
        std::fs::write(dir.join("notes.txt"), "").unwrap();
        let mut d = FileDialog::new(false, &dir.join("b.json"));
        assert_eq!(d.files.iter().map(|e| (e.name.as_str(), e.objects)).collect::<Vec<_>>(), [("a.json", 0), ("b.json", 2)]);
        assert_eq!((d.dirs.len(), d.name.as_str()), (1, "b.json"));
        d.name = "new".into();
        assert_eq!(d.target(), dir.join("new.json"));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

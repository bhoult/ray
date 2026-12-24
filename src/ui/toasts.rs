//! What the viewer has to say (a scene saved, a screenshot written, a
//! command that cannot be carried out): short notes at the foot of the
//! view, which fade by themselves. They used to be a line of grey text in
//! the menu bar, past the file's name, and were missed.

use super::icons::{self, Icon};
use super::{App, VIDEO_NOTE_SECS, open_externally, style};
use eframe::egui::{self, Color32, Vec2};
use std::path::PathBuf;
use std::time::Instant;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Note,
    Done,
    Trouble,
}

struct Toast {
    text: String,
    kind: Kind,
    /// a finished recording: buttons to play it and open its folder
    video: Option<PathBuf>,
    born: Instant,
    /// seconds it stays
    stays: f32,
}

#[derive(Default)]
pub struct Toasts {
    list: Vec<Toast>,
}

/// The most that show at once: an older one gives way.
const MOST: usize = 4;
const FADE_IN: f32 = 0.12;
const FADE_OUT: f32 = 0.35;

/// What a message is, by its words: they are written where things happen,
/// and all of them come through `App::say`.
pub fn kind_of(text: &str) -> Kind {
    let t = text.to_lowercase();
    let any = |words: &[&str]| words.iter().any(|w| t.contains(w));
    if any(&["fail", "cannot", "could not", "not saved", "no such", "error", "again to", "will be lost", "nothing to"]) {
        Kind::Trouble
    } else if ["saved", "opened", "copied", "quick save", "recovered", "reloaded"].iter().any(|w| t.starts_with(w)) {
        Kind::Done
    } else {
        Kind::Note
    }
}

/// What a message is about: its words up to the first number or colon. Of
/// two about the same thing the new one takes the old one's place (the fly
/// speed, a press at a time; the handle tools, in turn).
fn about(text: &str) -> &str {
    let end = text.find(|c: char| c.is_ascii_digit() || c == ':').unwrap_or(text.len());
    text[..end].trim_end()
}

/// How much of a toast shows at `age` seconds of `stays`.
fn presence(age: f32, stays: f32) -> f32 {
    (age / FADE_IN).min((stays - age) / FADE_OUT).clamp(0.0, 1.0)
}

/// Longer ones stay longer: time to read them.
fn time_to_read(text: &str) -> f32 {
    (2.6 + text.chars().count() as f32 * 0.035).min(9.0)
}

impl Toasts {
    pub fn push(&mut self, text: &str) {
        // (paths under the home folder as people write them)
        let text = &match std::env::var("HOME") {
            Ok(home) if home.len() > 1 => text.replace(&format!("{home}/"), "~/"),
            _ => text.to_string(),
        };
        // (what a screenshot was counting is over once it is written)
        if text.starts_with("saved") || text.starts_with("screenshot failed") {
            self.list.retain(|t| !t.text.starts_with("screenshot:"));
        }
        let toast = Toast { text: text.to_string(), kind: kind_of(text), video: None, born: Instant::now(), stays: time_to_read(text) };
        if let Some(old) = self.list.iter_mut().find(|t| t.video.is_none() && !about(text).is_empty() && about(&t.text) == about(text)) {
            // (in place, without fading in again)
            let shown = old.born.elapsed().as_secs_f32().min(FADE_IN);
            *old = toast;
            old.stays += shown;
            old.born = old.born.checked_sub(std::time::Duration::from_secs_f32(shown)).unwrap_or(old.born);
            return;
        }
        self.add(toast);
    }

    pub fn video(&mut self, path: PathBuf) {
        self.add(Toast { text: format!("saved {}", path.display()), kind: Kind::Done, video: Some(path), born: Instant::now(), stays: VIDEO_NOTE_SECS });
    }

    fn add(&mut self, t: Toast) {
        self.list.push(t);
        if self.list.len() > MOST {
            // (the oldest; a finished video's, with its buttons, last of all)
            let old = self.list.iter().position(|t| t.video.is_none()).unwrap_or(0);
            self.list.remove(old);
        }
    }
}

impl App {
    /// The toasts, one above another at the foot of the view.
    pub(super) fn show_toasts(&mut self, ctx: &egui::Context) {
        self.desk.toasts.list.retain(|t| t.born.elapsed().as_secs_f32() < t.stays);
        // (not in game mode while recording: they would be in the video)
        if self.desk.toasts.list.is_empty() || (self.game.is_some() && self.recorder.is_some()) {
            return;
        }
        // (before the first frame the view has no place yet)
        let view = if self.view_rect.is_finite() && self.view_rect.is_positive() { self.view_rect } else { ctx.content_rect() };
        let mut gone = None;
        let mut y = view.bottom() - if self.game.is_some() { 96.0 } else { 14.0 };
        for (i, t) in self.desk.toasts.list.iter().enumerate().rev() {
            let k = presence(t.born.elapsed().as_secs_f32(), t.stays);
            let area = egui::Area::new(egui::Id::new(("toast", i)))
                .order(egui::Order::Foreground)
                .pivot(egui::Align2::CENTER_BOTTOM)
                .fixed_pos(egui::pos2(view.center().x, y + (1.0 - k) * 6.0))
                .interactable(t.video.is_some())
                .show(ctx, |ui| {
                    ui.multiply_opacity(k);
                    ui.set_max_width((view.width() - 40.0).clamp(160.0, 620.0));
                    style::floating(ui).show(ui, |ui| {
                        ui.horizontal(|ui| {
                            let (icon, col) = match (t.kind, &t.video) {
                                (_, Some(_)) => (Icon::Film, style::QUANTITY),
                                (Kind::Trouble, _) => (Icon::Warn, style::WARN),
                                (Kind::Done, _) => (Icon::Check, style::GOOD),
                                (Kind::Note, _) => (Icon::Info, Color32::from_gray(150)),
                            };
                            let (r, _) = ui.allocate_exact_size(Vec2::splat(15.0), egui::Sense::hover());
                            icons::paint(ui.painter(), r, icon, col);
                            ui.add(egui::Label::new(egui::RichText::new(&t.text).color(Color32::from_gray(232))).wrap());
                            if let Some(path) = &t.video {
                                if ui.button("Play").on_hover_text("Open it in the desktop's video player.").clicked() {
                                    open_externally(path);
                                }
                                if ui.button("Folder").on_hover_text("Open the folder it is in.").clicked()
                                    && let Some(dir) = path.parent()
                                {
                                    open_externally(dir);
                                }
                                if icons::tool(ui, Icon::Close, "Dismiss", false, 20.0).on_hover_text("Dismiss").clicked() {
                                    gone = Some(i);
                                }
                            }
                        });
                    });
                });
            y -= area.response.rect.height() + 6.0;
        }
        if let Some(i) = gone {
            self.desk.toasts.list.remove(i);
        }
        // (they fade: frames while one comes or goes, else as it is due to)
        let next = self.desk.toasts.list.iter().map(|t| {
            let age = t.born.elapsed().as_secs_f32();
            if age < FADE_IN || age > t.stays - FADE_OUT { 0.016 } else { t.stays - FADE_OUT - age }
        });
        if let Some(s) = next.reduce(f32::min) {
            ctx.request_repaint_after(std::time::Duration::from_secs_f32(s.max(0.016)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_are_sorted_by_their_words() {
        assert_eq!(kind_of("saved saves/island.json"), Kind::Done);
        assert_eq!(kind_of("screenshot failed: the window was not captured"), Kind::Trouble);
        assert_eq!(kind_of("unsaved edits: Revert again to discard them and load the file"), Kind::Trouble);
        assert_eq!(kind_of("screenshot: 12 of 256 samples"), Kind::Note);
        assert_eq!(kind_of("the scene holds still (Z lets it go on)"), Kind::Note);
    }

    /// Two about the same thing are one; others stand side by side, no more
    /// than fit.
    #[test]
    fn a_newer_one_about_the_same_replaces() {
        let mut t = Toasts::default();
        t.push("fly speed 3.000 m/s");
        t.push("fly speed 4.500 m/s");
        assert_eq!(t.list.len(), 1);
        assert_eq!(t.list[0].text, "fly speed 4.500 m/s");
        t.push("screenshot: 3 of 8 samples");
        t.push("saved shot.png");
        assert_eq!(t.list.iter().map(|t| t.text.as_str()).collect::<Vec<_>>(), ["fly speed 4.500 m/s", "saved shot.png"]);
        for s in ["a", "b", "c", "d", "e"] {
            t.push(s);
        }
        assert_eq!(t.list.len(), MOST);
        assert_eq!(t.list.last().unwrap().text, "e");
    }

    #[test]
    fn a_switch_has_one_toast_and_a_video_outlasts_the_rest() {
        let mut t = Toasts::default();
        t.video(PathBuf::from("a.mp4"));
        for m in ["sound: on", "sound: off", "sound: on"] {
            t.push(m);
        }
        assert_eq!(t.list.len(), 2);
        assert_eq!(t.list[1].text, "sound: on");
        for m in ["alpha", "beta", "gamma", "delta", "epsilon"] {
            t.push(m);
        }
        assert_eq!(t.list.len(), MOST);
        assert!(t.list.iter().any(|t| t.video.is_some()));
    }

    #[test]
    fn they_come_and_go() {
        assert_eq!(presence(0.0, 3.0), 0.0);
        assert_eq!(presence(1.0, 3.0), 1.0);
        assert_eq!(presence(3.0, 3.0), 0.0);
        assert!(time_to_read(&"x".repeat(200)) > time_to_read("saved"));
    }
}

//! RAY_TEST_INPUT: keys, text and clicks at given frames, handed to egui as
//! the window's own events are, and what they led to, logged (tests).
//!
//! Steps are `frame:what`, apart by `;`. What is
//!   Ctrl+K, ArrowDown, Enter...  a key, with its modifiers
//!   =words                       those words typed
//!   @name                        a click on the thing of that name
//!   @@name                       a double click on it
//! The things with names are those that call `mark` as they are drawn. A
//! step begins at its frame, or at the first after it that takes input (egui
//! may draw a frame in two passes, and each counts), and takes up to four;
//! nine frames from its own a line says how things stand.

use super::{App, looks};
use eframe::egui::{self, Event, Key, Modifiers, PointerButton};

fn steps() -> &'static [(u32, String)] {
    static STEPS: std::sync::OnceLock<Vec<(u32, String)>> = std::sync::OnceLock::new();
    STEPS.get_or_init(|| parse(&std::env::var("RAY_TEST_INPUT").unwrap_or_default()))
}

fn parse(script: &str) -> Vec<(u32, String)> {
    script.split(';').filter_map(|s| s.split_once(':')).filter_map(|(f, what)| Some((f.trim().parse().ok()?, what.to_string()))).collect()
}

/// A key and its modifiers from `Ctrl+Shift+K`.
fn key(text: &str) -> Option<(Modifiers, Key)> {
    let mut m = Modifiers::NONE;
    let mut parts: Vec<&str> = text.split('+').collect();
    let key = Key::from_name(parts.pop()?)?;
    for p in parts {
        m |= match p {
            "Ctrl" => Modifiers::CTRL | Modifiers::COMMAND,
            "Shift" => Modifiers::SHIFT,
            "Alt" => Modifiers::ALT,
            _ => return None,
        };
    }
    Some((m, key))
}

/// Where the thing `name` is drawn (nothing is kept unless a script runs).
pub fn mark(ctx: &egui::Context, name: &str, rect: egui::Rect) {
    if !steps().is_empty() {
        ctx.data_mut(|d| d.insert_temp(egui::Id::new(("script", name)), rect));
    }
}

impl App {
    pub(super) fn script_input(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        self.desk.script.resize(steps().len(), 0);
        for ((at, what), stage) in steps().iter().zip(&mut self.desk.script) {
            if self.frames < *at || *stage > 5 {
                continue;
            }
            let t = *stage;
            *stage += 1;
            if let Some(name) = what.strip_prefix('@') {
                let (name, double) = name.strip_prefix('@').map_or((name, false), |n| (n, true));
                let Some(rect) = ctx.data(|d| d.get_temp::<egui::Rect>(egui::Id::new(("script", name)))) else {
                    if t == 0 {
                        eprintln!("test: input: nothing called {name} is drawn");
                    }
                    continue;
                };
                let pos = rect.center();
                let button = |pressed| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
                match t {
                    0 => raw.events.push(Event::PointerMoved(pos)),
                    // (at once: two clicks further apart than 0.3 s are no
                    // double click, and the machine may be busy)
                    1 if double => raw.events.extend([true, false, true, false].map(button)),
                    1 => raw.events.extend([true, false].map(button)),
                    _ => {}
                }
            } else if t == 0 {
                if let Some(words) = what.strip_prefix('=') {
                    raw.events.push(Event::Text(words.to_string()));
                } else if let Some((modifiers, key)) = key(what) {
                    raw.modifiers = modifiers;
                    raw.events.extend([true, false].map(|pressed| Event::Key { key, physical_key: None, pressed, repeat: false, modifiers }));
                } else {
                    eprintln!("test: input: no key called {what}");
                }
            }
        }
    }

    /// How things stand after each step.
    pub(super) fn script_log(&mut self, ctx: &egui::Context) {
        for (i, (at, what)) in steps().iter().enumerate() {
            if self.frames >= at + 9 && self.desk.script.get(i).is_some_and(|s| *s == 6) {
                self.desk.script[i] = 7;
                let has = ctx.memory(|m| m.focused());
                let keys = match has {
                    None => "none",
                    Some(id) if id == egui::Id::new("browser search") => "the search",
                    Some(id) if id == egui::Id::new("browser name") => "the name",
                    Some(_) => "another",
                };
                let own = self.own_settings();
                let look = looks::LOOKS.iter().find(|l| l.is_on(&own, &self.settings)).map_or("by hand", |l| l.name);
                eprintln!(
                    "test: after {what}: scene {}, {} objects, mode {}, look {look}, browser {}, palette {}, unsaved {}, view {:.0}x{:.0}, focus {keys}",
                    self.path.file_name().unwrap_or_default().to_string_lossy(),
                    self.doc.objects().len(),
                    self.settings.mode.label(),
                    self.file_dialog.as_ref().map_or("closed".into(), |d| d.state()),
                    self.desk.palette.as_ref().map_or("closed".into(), |p| p.state()),
                    self.doc.dirty,
                    self.view_rect.width(),
                    self.view_rect.height()
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scripts_are_read() {
        assert_eq!(parse("20:Ctrl+K; 30:=add box;x"), [(20, "Ctrl+K".to_string()), (30, "=add box".to_string())]);
        assert_eq!(key("Ctrl+Shift+K"), Some((Modifiers::CTRL | Modifiers::COMMAND | Modifiers::SHIFT, Key::K)));
        assert_eq!(key("ArrowDown"), Some((Modifiers::NONE, Key::ArrowDown)));
        assert_eq!(key("Hyper+K"), None);
    }
}

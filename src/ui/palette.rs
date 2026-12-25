//! The command palette (Ctrl+K): every command, render mode, look, shape to
//! add and object of the scene, found by typing a few letters of its name.

use super::actions::{self, Act};
use super::doc::Selection;
use super::{App, arrange, looks, schema, style, why_not};
use crate::settings::Mode;
use eframe::egui;

/// The palette while it is open: what is typed and which entry is lit.
#[derive(Default)]
pub struct Palette {
    query: String,
    at: usize,
}

impl Palette {
    /// (for the tests' log)
    pub fn state(&self) -> String {
        format!("'{}' at {}", self.query, self.at)
    }

    pub fn with(query: &str) -> Palette {
        Palette { query: query.to_string(), at: 0 }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Do {
    Act(Act),
    Mode(Mode),
    Look(usize),
    Add(&'static str),
    Light,
    Environment,
    Line(arrange::Line),
    /// an object of the scene, by its place in the list
    Select(usize),
    /// a new scene left unsaved, by its place among them
    Recover(usize),
}

struct Entry {
    does: Do,
    name: String,
    /// at the right: its keys, or what kind of thing it is
    side: String,
    tip: &'static str,
    can: bool,
}

/// How well `query` finds `name`: None unless its letters come in order;
/// more for letters that start words and that follow one another. An
/// entry's name shorter, better among equals.
pub fn score(query: &str, name: &str) -> Option<i32> {
    let name: Vec<char> = name.to_lowercase().chars().collect();
    let mut total = 0;
    for word in query.to_lowercase().split_whitespace() {
        let word: Vec<char> = word.chars().collect();
        // the best over every place the word could begin (names are short)
        let best = (0..name.len()).filter(|&i| name[i] == word[0]).filter_map(|start| {
            let (mut at, mut points, mut last) = (start, 0, None);
            for &c in &word {
                let i = (at..name.len()).find(|&i| name[i] == c)?;
                let starts = i == 0 || !name[i - 1].is_alphanumeric();
                points += 1 + if starts { 8 } else { 0 } + if last == Some(i.wrapping_sub(1)) && i > 0 { 5 } else { 0 };
                last = Some(i);
                at = i + 1;
            }
            Some(points)
        });
        total += best.max()?;
    }
    Some(total * 100 - name.len() as i32)
}

impl App {
    fn palette_entries(&self, ctx: &egui::Context) -> Vec<Entry> {
        let mut all: Vec<Entry> = actions::ACTIONS
            .iter()
            .filter(|a| a.act != Act::Palette)
            .map(|a| Entry { does: Do::Act(a.act), name: self.act_name(a.act).trim_end_matches('…').to_string(), side: a.keys.first().map(|k| ctx.format_shortcut(k)).unwrap_or_default(), tip: a.tip, can: self.can(a.act) })
            .collect();
        let entry = |does, name: String, side: &str, tip| Entry { does, name, side: side.to_string(), tip, can: true };
        all.push(entry(Do::Environment, "Environment".into(), "window", "The scene's sun, sky, time of day, fog, colours and gravity."));
        let picked = self.in_line().len();
        all.extend(arrange::LINES.iter().map(|(line, name, tip)| Entry { can: picked >= line.least(), ..entry(Do::Line(*line), format!("Line up: {}", name.to_lowercase()), "line up", *tip) }));
        all.extend(Mode::ALL.iter().enumerate().map(|(i, m)| entry(Do::Mode(*m), format!("Render mode: {}", m.label()), &format!("{}", i + 1), "How the image is computed.")));
        all.extend(looks::LOOKS.iter().enumerate().map(|(i, l)| entry(Do::Look(i), format!("Look: {}", l.name), "look", l.tip)));
        all.push(entry(Do::Light, "Add light".into(), "add", "A small glowing sphere that floats in front of the camera."));
        all.extend(schema::shapes().iter().map(|s| entry(Do::Add(s.ty), format!("Add {}", s.ty.replace('_', " ")), "add", s.desc)));
        all.extend(self.desk.left.iter().enumerate().map(|(i, l)| entry(Do::Recover(i), format!("Recover {}{}", if l.had.is_none() { "new scene: " } else { "" }, l.says()), "unsaved", super::fresh::LEFT)));
        all.extend(self.doc.objects().iter().enumerate().map(|(i, o)| entry(Do::Select(i), format!("Select {}", super::history::name_of(o)), "object", "Select it: its parameters show in the scene panel (the full stop key frames it in the view).")));
        all
    }

    pub(super) fn palette_window(&mut self, ctx: &egui::Context) {
        let Some(mut pal) = self.desk.palette.take() else { return };
        let mut found = self.palette_entries(ctx);
        let query = pal.query.trim().to_string();
        if !query.is_empty() {
            let mut scored: Vec<(i32, Entry)> = found.into_iter().filter_map(|e| score(&query, &e.name).map(|s| (s + if e.can { 0 } else { -300 }, e))).collect();
            scored.sort_by_key(|(s, _)| std::cmp::Reverse(*s));
            found = scored.into_iter().map(|(_, e)| e).collect();
        }
        let (mut run, mut close) = (None, false);
        let step = |k| ctx.input_mut(|i| i.count_and_consume_key(egui::Modifiers::NONE, k));
        let (down, up) = (step(egui::Key::ArrowDown), step(egui::Key::ArrowUp));
        let moved = down + up > 0;
        pal.at = (pal.at + down).saturating_sub(up).min(found.len().saturating_sub(1));
        let enter = ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter));
        let id = egui::Id::new("command palette");
        let screen = ctx.content_rect();
        let area = egui::Modal::default_area(id).anchor(egui::Align2::CENTER_TOP, egui::vec2(0.0, screen.height() * 0.14)).default_height(480.0);
        let r = egui::Modal::new(id).area(area).frame(style::floating_ctx(ctx).inner_margin(egui::Margin::same(8))).backdrop_color(egui::Color32::from_black_alpha(60)).show(ctx, |ui| {
            ui.set_width(520.0_f32.min(screen.width() - 40.0));
            let field = ui.add(egui::TextEdit::singleline(&mut pal.query).hint_text("Type a command, a shape, a look or an object's name").font(egui::FontId::proportional(16.0)).margin(egui::Margin::symmetric(8, 7)).desired_width(f32::INFINITY));
            field.request_focus();
            if field.changed() {
                pal.at = 0;
            }
            ui.add_space(4.0);
            if found.is_empty() {
                style::note(ui, "Nothing by that name. Try a word from its menu entry, or part of a shape's type.");
            }
            ui.spacing_mut().item_spacing.y = 0.0;
            let row_h = 26.0;
            let mut list = egui::ScrollArea::vertical().max_height(row_h * 13.0).auto_shrink([false, true]);
            if moved || field.changed() {
                list = list.vertical_scroll_offset((pal.at as f32 - 6.0).max(0.0) * row_h);
            }
            list.show_rows(ui, row_h, found.len(), |ui, range| {
                for i in range {
                    let e = &found[i];
                    let (rect, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), row_h), egui::Sense::click());
                    super::script::mark(ctx, &e.name, rect);
                    // (the pointer lights an entry when it moves, not when the
                    // list moves under it)
                    if resp.hovered() && ui.input(|i| i.pointer.is_moving()) {
                        pal.at = i;
                    }
                    let v = ui.visuals();
                    let lit = i == pal.at;
                    let p = ui.painter();
                    if lit {
                        p.rect_filled(rect, egui::CornerRadius::same(4), v.widgets.hovered.weak_bg_fill);
                    }
                    let col = if !e.can { v.weak_text_color() } else if lit { v.strong_text_color() } else { v.text_color() };
                    p.text(rect.left_center() + egui::vec2(8.0, 0.0), egui::Align2::LEFT_CENTER, &e.name, egui::FontId::proportional(14.0), col);
                    p.text(rect.right_center() - egui::vec2(8.0, 0.0), egui::Align2::RIGHT_CENTER, &e.side, egui::FontId::proportional(12.0), if lit { style::WEAK_LIT } else { v.weak_text_color() });
                    if resp.clicked() {
                        pal.at = i;
                        run = Some(i);
                    }
                }
            });
            if let Some(e) = found.get(pal.at) {
                ui.add_space(6.0);
                let why = match e.does {
                    Do::Act(a) if !e.can => why_not(a),
                    Do::Line(line) if !e.can => line.why_not(),
                    _ => "",
                };
                let text = if why.is_empty() { e.tip } else { why };
                // (a line or two; the whole of it is in the menus and the help)
                style::note(ui, super::first_sentence(text, 150));
            }
        });
        if enter && !found.is_empty() {
            run = Some(pal.at);
        }
        if r.backdrop_response.clicked() || ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) || ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::K)) {
            close = true;
        }
        match run.and_then(|i| found.get(i)) {
            Some(e) if e.can => {
                let does = e.does;
                ctx.memory_mut(|m| m.stop_text_input());
                self.palette_does(does);
            }
            _ if close => ctx.memory_mut(|m| m.stop_text_input()),
            _ => self.desk.palette = Some(pal),
        }
    }

    fn palette_does(&mut self, does: Do) {
        match does {
            Do::Act(a) => self.run_act(a),
            Do::Mode(m) => self.settings.mode = m,
            Do::Look(i) => self.set_look(i),
            Do::Add(ty) => self.add_object(ty),
            Do::Light => self.add_light(),
            Do::Environment => self.show_env = true,
            Do::Line(line) => self.line_up(line),
            Do::Select(top) => self.sel = Selection::Node { top, sub: vec![] },
            Do::Recover(i) => {
                if let Some(l) = self.desk.left.get(i) {
                    let _ = self.recover(l.copy.clone());
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn best<'a>(q: &str, names: &[&'a str]) -> Option<&'a str> {
        names.iter().filter_map(|n| Some((score(q, n)?, *n))).max().map(|x| x.1)
    }

    #[test]
    fn finds_by_a_few_letters() {
        let names = ["Save", "Save as", "Quick save", "Screenshot", "Drop all", "Selection outline", "Add menger", "Add mandelbulb"];
        assert_eq!(best("save", &names), Some("Save"));
        assert_eq!(best("qs", &names), Some("Quick save"));
        assert_eq!(best("bulb", &names), Some("Add mandelbulb"));
        assert_eq!(best("add me", &names), Some("Add menger"));
        assert_eq!(best("shot", &names), Some("Screenshot"));
        assert_eq!(best("zebra", &names), None);
        // (words in any order)
        assert_eq!(best("outline sel", &names), Some("Selection outline"));
    }
}

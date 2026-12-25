//! The editor's look and its common rows: one theme, section headers, and
//! the property rows every panel builds from (the name on the left, its
//! editor on the right), so that the same kind of value is edited the same
//! way everywhere: a bounded number with a slider, an open-ended one (a
//! position, a size) by dragging its box, a switch with a checkbox, one of a
//! few choices with buttons side by side.

use eframe::egui::{self, Color32, CornerRadius, FontFamily, FontId, Pos2, Stroke, TextStyle, Vec2};
use std::ops::RangeInclusive;
use std::sync::Arc;

/// What is held: the selection, in the lists, the tools and the view alike
/// (the outline round it, render/post.rs, is this amber too).
pub const ACCENT: Color32 = Color32::from_rgb(0xff, 0xa0, 0x20);
/// The same as a field behind text, and that text.
pub const HELD: Color32 = Color32::from_rgb(0x5e, 0x42, 0x17);
pub const HELD_TEXT: Color32 = Color32::from_rgb(0xff, 0xe2, 0xb4);
/// How much of something: sliders, cost bars, progress, ray's own load.
pub const QUANTITY: Color32 = Color32::from_rgb(0x4a, 0x93, 0xe6);
pub const GOOD: Color32 = Color32::from_rgb(0x62, 0xb8, 0x7a);
pub const WARN: Color32 = Color32::from_rgb(0xff, 0x8a, 0x5c);
pub const ERROR: Color32 = Color32::from_rgb(0xf0, 0x5a, 0x5a);
/// The width of the name column of property rows (their longest name's, so
/// that the editors start on one line down every section of a panel), and
/// the least of a number's box (so that they end on one).
pub const LABEL_W: f32 = 118.0;
const VALUE_W: f32 = 56.0;
const ROW_GAP: f32 = 10.0;

/// UI fonts from the system, ahead of egui's light default (which stays
/// behind them, with the emoji and symbol fallbacks): Noto Sans for the
/// text, DejaVu Sans for the symbols it lacks (arrows, ✕, ☀...).
const FONTS: &[(&str, &str)] = &[("ui", "/usr/share/fonts/truetype/noto/NotoSans-Regular.ttf"), ("ui symbols", "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf")];
/// Titles and the names of sections (the text's own weight where it is not
/// there).
const BOLD: &str = "/usr/share/fonts/truetype/noto/NotoSans-Bold.ttf";
const STRONG: &str = "strong";

/// The bold face at `size` points.
pub fn strong(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(STRONG.into()))
}

/// The surfaces are greys with no tint at all: the picture's colours are
/// judged beside them. From the deepest: fields to type in, panels, windows
/// over them, controls, controls under the pointer.
const FIELD: Color32 = Color32::from_gray(0x13);
const PANEL: Color32 = Color32::from_gray(0x1d);
const RAISED: Color32 = Color32::from_gray(0x27);
const CONTROL: Color32 = Color32::from_gray(0x31);
const LIT: Color32 = Color32::from_gray(0x3f);
const EDGE: Color32 = Color32::from_gray(0x36);
/// Text that comes second: 4.5 to 1 and over on every surface but a lit one,
/// where it is `WEAK_LIT` (the keys in a menu, at the right of the palette).
const WEAK: Color32 = Color32::from_gray(0x98);
pub const WEAK_LIT: Color32 = Color32::from_gray(0xb8);

pub fn apply(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    let mut at = 0;
    for (name, path) in FONTS {
        if let Ok(bytes) = std::fs::read(path) {
            fonts.font_data.insert(name.to_string(), Arc::new(egui::FontData::from_owned(bytes)));
            fonts.families.entry(FontFamily::Proportional).or_default().insert(at, name.to_string());
            at += 1;
        }
    }
    let mut strong = fonts.families.get(&FontFamily::Proportional).cloned().unwrap_or_default();
    if let Ok(bytes) = std::fs::read(BOLD) {
        fonts.font_data.insert("ui bold".into(), Arc::new(egui::FontData::from_owned(bytes)));
        strong.insert(0, "ui bold".into());
    }
    fonts.families.insert(FontFamily::Name(STRONG.into()), strong);
    ctx.set_fonts(fonts);
    ctx.all_styles_mut(|s| {
        s.text_styles = [
            (TextStyle::Small, FontId::proportional(11.5)),
            (TextStyle::Body, FontId::proportional(13.0)),
            (TextStyle::Button, FontId::proportional(13.0)),
            (TextStyle::Heading, self::strong(15.0)),
            (TextStyle::Monospace, FontId::monospace(12.5)),
        ]
        .into();
        s.animation_time = 0.11;
        let sp = &mut s.spacing;
        sp.item_spacing = Vec2::new(7.0, 5.0);
        sp.button_padding = Vec2::new(8.0, 3.0);
        sp.interact_size.y = 22.0;
        sp.indent = 14.0;
        sp.text_edit_width = 180.0;
        sp.slider_rail_height = 4.0;
        sp.icon_width = 15.0;
        sp.icon_width_inner = 9.0;
        sp.menu_margin = egui::Margin::same(6);
        sp.window_margin = egui::Margin::same(12);
        // (thin, and faint until a list is under the pointer; but there: a
        // list cut off at a whole row looked like all there was)
        sp.scroll = egui::style::ScrollStyle { bar_width: 7.0, floating_width: 3.0, dormant_handle_opacity: 0.35, ..egui::style::ScrollStyle::floating() };
        let v = &mut s.visuals;
        *v = egui::Visuals::dark();
        v.panel_fill = PANEL;
        v.window_fill = RAISED;
        v.extreme_bg_color = FIELD;
        v.text_edit_bg_color = Some(FIELD);
        v.faint_bg_color = Color32::from_gray(0x24);
        v.window_stroke = Stroke::new(1.0, Color32::from_gray(0x44));
        v.window_corner_radius = CornerRadius::same(8);
        v.menu_corner_radius = CornerRadius::same(6);
        v.window_shadow = egui::Shadow { offset: [0, 8], blur: 28, spread: 0, color: Color32::from_black_alpha(120) };
        v.popup_shadow = egui::Shadow { offset: [0, 4], blur: 14, spread: 0, color: Color32::from_black_alpha(110) };
        v.selection.bg_fill = HELD;
        v.selection.stroke = Stroke::new(1.0, HELD_TEXT);
        v.hyperlink_color = QUANTITY;
        v.warn_fg_color = WARN;
        v.error_fg_color = ERROR;
        v.weak_text_color = Some(WEAK);
        for w in [&mut v.widgets.noninteractive, &mut v.widgets.inactive, &mut v.widgets.hovered, &mut v.widgets.active, &mut v.widgets.open] {
            w.corner_radius = CornerRadius::same(4);
            w.expansion = 0.0;
        }
        v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, EDGE);
        v.widgets.noninteractive.fg_stroke.color = Color32::from_gray(0xb6);
        v.widgets.inactive.fg_stroke.color = Color32::from_gray(0xd6);
        v.widgets.inactive.weak_bg_fill = CONTROL;
        v.widgets.inactive.bg_fill = Color32::from_gray(0x3a);
        v.widgets.hovered.fg_stroke.color = Color32::from_gray(0xf2);
        v.widgets.hovered.weak_bg_fill = LIT;
        v.widgets.hovered.bg_fill = Color32::from_gray(0x4a);
        v.widgets.hovered.bg_stroke = Stroke::new(1.0, Color32::from_gray(0x5c));
        v.widgets.active.fg_stroke.color = Color32::WHITE;
        v.widgets.active.weak_bg_fill = Color32::from_gray(0x50);
        v.widgets.active.bg_fill = Color32::from_gray(0x5a);
        v.widgets.active.bg_stroke = Stroke::new(1.0, Color32::from_gray(0x78));
        v.widgets.open.weak_bg_fill = Color32::from_gray(0x2f);
        v.widgets.open.bg_fill = LIT;
        v.widgets.open.bg_stroke = Stroke::new(1.0, Color32::from_gray(0x50));
        v.slider_trailing_fill = true;
        v.handle_shape = egui::style::HandleShape::Rect { aspect_ratio: 0.45 };
        v.striped = false;
    });
}

/// The frame of what floats over the view: the tools, a toast, the palette.
pub fn floating(ui: &egui::Ui) -> egui::Frame {
    floating_ctx(ui.ctx())
}

pub fn floating_ctx(ctx: &egui::Context) -> egui::Frame {
    egui::Frame::popup(&ctx.style()).fill(Color32::from_rgba_unmultiplied(0x22, 0x22, 0x22, 0xf2)).stroke(Stroke::new(1.0, Color32::from_white_alpha(24)))
}

/// The keys at the right of a menu's entry, which is lit under the pointer.
pub fn keys(text: impl Into<String>) -> egui::RichText {
    egui::RichText::new(text).color(WEAK_LIT)
}

/// What a panel holds, kept to the panel's width: egui widens a panel by what
/// a row runs over it, on every frame again, and never back, and the view
/// beside it is then drawn anew at another size. Clear of the scroll bar too,
/// whether there is one or not: nothing moves aside as it comes and goes.
pub fn held<R>(ui: &mut egui::Ui, body: impl FnOnce(&mut egui::Ui) -> R) -> R {
    let room = ui.available_rect_before_wrap();
    let mut inner = ui.new_child(egui::UiBuilder::new().max_rect(room.with_max_x(room.right() - 6.0)));
    let r = body(&mut inner);
    ui.advance_cursor_after_rect(inner.min_rect().with_max_x(room.right()));
    r
}

/// Before a slider with something ahead of it in its row (a box to tick, a
/// colour): narrower by as much, so that its value box stands with the others.
pub fn rest(ui: &mut egui::Ui) {
    let ahead = ui.cursor().left() - ui.min_rect().left();
    let sp = ui.spacing_mut();
    sp.slider_width = (sp.slider_width - ahead).max(30.0);
}

/// Before a button in a wrapped row that is not simply one (a menu, one that
/// can be greyed out): on to the next line if it has no room on this. (egui
/// moves only plain buttons on: the others ran out of the panel, and the
/// panel grew by as much, with the picture drawn anew at another size.)
pub fn room(ui: &mut egui::Ui, text: &str) {
    let w = ui.painter().layout_no_wrap(text.to_string(), TextStyle::Button.resolve(ui.style()), Color32::WHITE).size().x;
    if ui.available_size_before_wrap().x < w + 2.0 * ui.spacing().button_padding.x {
        ui.end_row();
    }
}

/// The one button of a window that does what it is for.
pub fn primary(ui: &mut egui::Ui, text: &str) -> egui::Response {
    ui.add(egui::Button::new(egui::RichText::new(text).font(strong(13.0)).color(Color32::from_gray(0x16))).fill(ACCENT))
}

/// A panel's title, with optional buttons to its right.
pub fn title(ui: &mut egui::Ui, text: &str, right: impl FnOnce(&mut egui::Ui)) {
    ui.add_space(2.0);
    ui.horizontal(|ui| {
        // (the right end first: a long name takes what that leaves, not the
        // whole row with the rest run out of the panel)
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            right(ui);
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                ui.add(egui::Label::new(egui::RichText::new(text).heading().color(ui.visuals().strong_text_color())).truncate());
            });
        });
    });
    ui.add_space(2.0);
}

/// A section of a panel: a header that folds it away.
pub fn section<R>(ui: &mut egui::Ui, id: impl std::hash::Hash, text: &str, open: bool, body: impl FnOnce(&mut egui::Ui) -> R) -> Option<R> {
    // (RAY_TEST_SECTIONS=name,name: those sections open from the start and
    // the others closed, for tests' pictures of rows that are closed by
    // default or far down a panel)
    let open = std::env::var("RAY_TEST_SECTIONS").map_or(open, |v| v.split(',').any(|n| n.trim().eq_ignore_ascii_case(text)));
    // (a hairline above each, so that a panel reads as its sections)
    ui.add_space(5.0);
    let (line, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 1.0), egui::Sense::hover());
    ui.painter().hline(line.x_range(), line.center().y, Stroke::new(1.0, ui.visuals().widgets.noninteractive.bg_stroke.color));
    ui.add_space(1.0);
    egui::CollapsingHeader::new(egui::RichText::new(format!(" {text}")).font(strong(13.0)).color(ui.visuals().strong_text_color()))
        .id_salt(id)
        .default_open(open)
        .icon(chevron)
        .show_unindented(ui, |ui| {
            let r = body(ui);
            ui.add_space(3.0);
            r
        })
        .body_returned
}

/// A section's sign: a chevron that turns as it opens.
fn chevron(ui: &mut egui::Ui, openness: f32, resp: &egui::Response) {
    let c = resp.rect.center();
    let (s, k) = (std::f32::consts::FRAC_PI_2 * (openness - 1.0)).sin_cos();
    let turn = |x: f32, y: f32| c + Vec2::new(x * k - y * s, x * s + y * k);
    let col = if resp.hovered() { ui.visuals().strong_text_color() } else { ui.visuals().weak_text_color() };
    ui.painter().add(egui::Shape::line(vec![turn(-3.5, -1.8) - Vec2::new(3.0, 0.0), turn(0.0, 1.8) - Vec2::new(3.0, 0.0), turn(3.5, -1.8) - Vec2::new(3.0, 0.0)], Stroke::new(1.5, col)));
}

/// Text that explains, dimmer than the values around it.
pub fn note(ui: &mut egui::Ui, text: impl Into<String>) -> egui::Response {
    ui.add(egui::Label::new(egui::RichText::new(text).small().color(ui.visuals().weak_text_color())).wrap())
}

/// A description this long (characters) or shorter shows whole.
const DESCRIPTION_WHOLE: usize = 260;

/// The first sentence of a description too long to show whole (None: it
/// shows whole: short, or one sentence, or with little after the first).
/// A sentence ends at a full stop before a space and a capital, outside
/// brackets, and not after an initial ("J. W. Alexander") or "e.g."; one
/// shorter than 40 characters takes the next with it.
pub fn first_sentence(text: &str) -> Option<&str> {
    if text.len() <= DESCRIPTION_WHOLE {
        return None;
    }
    let mut depth = 0i32;
    // the word before: how long, and whether it is one capital (an initial)
    let (mut word, mut initial) = (0, false);
    for (i, c) in text.char_indices() {
        match c {
            '(' | '[' => depth += 1,
            ')' | ']' => depth -= 1,
            '.' if depth <= 0 && i + 1 >= 40 && !(word == 1 && initial) && !text[..i].ends_with("e.g") && !text[..i].ends_with("i.e") => {
                let mut rest = text[i + 1..].chars();
                if rest.next() == Some(' ') && rest.next().is_some_and(char::is_uppercase) {
                    let end = i + 1;
                    return (end + 80 < text.len()).then(|| &text[..end]);
                }
            }
            _ => {}
        }
        if c.is_alphanumeric() {
            initial = word == 0 && c.is_uppercase();
            word += 1;
        } else if !matches!(c, ')' | ']' | '"' | '\'' | '.') {
            // (a bracket or a quote closed before the full stop, and the
            // dots of "...", leave the word before as it was)
            word = 0;
        }
    }
    None
}

/// A shape's description under its name: whole when short. Of a long one
/// (the flame's took ten lines of the panel, above what is edited) the
/// first sentence, with "more" under it for the rest: the rest shows on
/// hover, and a click opens it, for every description, until "less"
/// (`whole`: a preference, kept).
pub fn description(ui: &mut egui::Ui, text: &str, whole: &mut bool) {
    let Some(first) = first_sentence(text) else {
        note(ui, text);
        return;
    };
    note(ui, if *whole { text } else { first });
    let (label, tip) = if *whole { ("less", "Only the first sentence of long descriptions.") } else { ("more…", text) };
    if ui.add(egui::Link::new(egui::RichText::new(label).small())).on_hover_text(tip).clicked() {
        *whole = !*whole;
    }
}

/// A grid of property rows (`row`, `slider`, `check`, `choice`), its
/// sliders as wide as the panel allows.
pub fn props<R>(ui: &mut egui::Ui, id: impl std::hash::Hash, body: impl FnOnce(&mut egui::Ui) -> R) -> R {
    props_wide(ui, LABEL_W, id, body)
}

/// `props` with names `label_w` wide (a window whose sections should line
/// up gives them all the width of its longest name).
pub fn props_wide<R>(ui: &mut egui::Ui, label_w: f32, id: impl std::hash::Hash, body: impl FnOnce(&mut egui::Ui) -> R) -> R {
    let w = ui.available_width();
    ui.scope(|ui| {
        // set before the grid: inside it the cells' widths come from the last frame
        // (room for the value box too: a row wider than the panel would widen
        // it, and the next frame's sliders with it)
        let sp = ui.spacing_mut();
        sp.interact_size.x = VALUE_W;
        // (a list of choices fills the column too)
        sp.combo_width = (w - label_w - ROW_GAP).clamp(100.0, 260.0 + VALUE_W);
        sp.slider_width = (w - label_w - ROW_GAP - VALUE_W - sp.item_spacing.x).clamp(60.0, 260.0);
        // (a slider's filled part is egui's selection colour: here it says how
        // much, `segmented` puts the other back)
        ui.visuals_mut().selection.bg_fill = QUANTITY.gamma_multiply(0.75);
        egui::Grid::new(id).num_columns(2).min_col_width(label_w).spacing([ROW_GAP, 5.0]).show(ui, body).inner
    })
    .inner
}

/// A property's name: words, not the file's snake_case.
pub fn pretty(key: &str) -> String {
    key.replace('_', " ")
}

/// One property row: its name (with `tip` on hover), then what `add` puts
/// beside it.
pub fn row<R>(ui: &mut egui::Ui, name: &str, tip: &str, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    let l = ui.label(name);
    if !tip.is_empty() {
        l.on_hover_text(tip);
    }
    let r = add(ui);
    ui.end_row();
    r
}

/// A slider's number as text: a zero with four decimals at most, where one
/// that runs over decades wrote it 0.000000. (The text alone: egui's own limit
/// on the decimals rounds the value too, each time the slider is drawn, and
/// calls that a change: an edit no one made.)
fn number(v: f64, decimals: RangeInclusive<usize>) -> String {
    egui::emath::format_with_decimals_in_range(v, (*decimals.start()).min(4)..=*decimals.end())
}

/// A bounded number: a slider with its value box.
pub fn slider<N: egui::emath::Numeric>(ui: &mut egui::Ui, name: &str, tip: &str, v: &mut N, range: RangeInclusive<N>, log: bool) -> bool {
    row(ui, name, tip, |ui| ui.add(egui::Slider::new(v, range).logarithmic(log).custom_formatter(number)).on_hover_text(tip).changed())
}

/// `slider`, greyed out unless `on`.
pub fn slider_if<N: egui::emath::Numeric>(ui: &mut egui::Ui, on: bool, name: &str, tip: &str, v: &mut N, range: RangeInclusive<N>, log: bool) -> bool {
    row(ui, name, tip, |ui| ui.add_enabled(on, egui::Slider::new(v, range).logarithmic(log).custom_formatter(number)).on_hover_text(tip).changed())
}

/// A switch.
pub fn check(ui: &mut egui::Ui, name: &str, tip: &str, v: &mut bool) -> bool {
    row(ui, name, tip, |ui| ui.checkbox(v, "").on_hover_text(tip).changed())
}

/// `check`, greyed out unless `on`.
pub fn check_if(ui: &mut egui::Ui, on: bool, name: &str, tip: &str, v: &mut bool) -> bool {
    row(ui, name, tip, |ui| ui.add_enabled(on, egui::Checkbox::without_text(v)).on_hover_text(tip).changed())
}

/// One of a few choices, as buttons side by side: (value, name, tip) each.
/// Returns the one clicked, if it differs from `current`.
pub fn choice<T: PartialEq + Copy>(ui: &mut egui::Ui, name: &str, tip: &str, current: T, options: &[(T, &str, &str)]) -> Option<T> {
    row(ui, name, tip, |ui| segmented(ui, current, options, |_| true))
}

/// The buttons of `choice`, on their own; `enabled` can grey some out.
pub fn segmented<T: PartialEq + Copy>(ui: &mut egui::Ui, current: T, options: &[(T, &str, &str)], enabled: impl Fn(T) -> bool) -> Option<T> {
    let mut picked = None;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 2.0;
        ui.visuals_mut().selection.bg_fill = HELD;
        for &(v, name, tip) in options {
            let r = ui.add_enabled(enabled(v), egui::Button::selectable(current == v, name)).on_hover_text(tip);
            if r.clicked() && current != v {
                picked = Some(v);
            }
        }
    });
    picked
}

/// A colour (linear RGB 0..1).
pub fn colour(ui: &mut egui::Ui, name: &str, tip: &str, c: &mut [f32; 3]) -> bool {
    row(ui, name, tip, |ui| ui.color_edit_button_rgb(c).on_hover_text(tip).changed())
}

/// What a list's row stands on: amber when selected, lit under the pointer.
pub fn row_fill(ui: &egui::Ui, rect: egui::Rect, selected: bool, hovered: bool) {
    if selected {
        ui.painter().rect_filled(rect, CornerRadius::same(4), HELD);
    } else if hovered {
        ui.painter().rect_filled(rect, CornerRadius::same(4), ui.visuals().widgets.inactive.weak_bg_fill);
    }
}

/// A list's row: its name and what kind of thing it is, on one baseline.
pub fn row_text(ui: &egui::Ui, rect: egui::Rect, text: &str, kind: &str, selected: bool, dim: bool) {
    let v = ui.visuals();
    let (col, weak) = match (selected, dim) {
        (true, false) => (HELD_TEXT, HELD_TEXT.gamma_multiply(0.7)),
        (_, true) => (v.weak_text_color(), v.weak_text_color()),
        _ => (Color32::from_gray(0xdc), v.weak_text_color()),
    };
    let p = ui.painter_at(rect);
    let base = |g: &egui::Galley| g.rows.first().and_then(|r| r.glyphs.first()).map_or(0.0, |c| c.pos.y);
    let g = p.layout_no_wrap(text.to_string(), TextStyle::Body.resolve(ui.style()), col);
    let at = Pos2::new(rect.left(), rect.center().y - g.size().y * 0.5);
    let (tw, line) = (g.size().x, at.y + base(&g));
    p.galley(at, g, col);
    if !kind.is_empty() {
        let g = p.layout_no_wrap(kind.to_string(), TextStyle::Small.resolve(ui.style()), weak);
        p.galley(Pos2::new(rect.left() + tw + 7.0, line - base(&g)), g, weak);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// WCAG's contrast ratio of a text on an opaque surface.
    fn contrast(text: Color32, on: Color32) -> f32 {
        let light = |c: Color32| {
            let [r, g, b] = [c.r(), c.g(), c.b()].map(|v| {
                let v = v as f32 / 255.0;
                if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
            });
            0.2126 * r + 0.7152 * g + 0.0722 * b
        };
        let (a, b) = (light(text), light(on));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    /// A row that runs over does not widen the panel it is in, nor does the
    /// scroll bar that comes as there is more in it than its height.
    #[test]
    fn a_panel_keeps_its_width() {
        let ctx = egui::Context::default();
        let widths: Vec<f32> = (0..30)
            .map(|frame| {
                let tall = if frame < 3 { 20.0 } else { 30000.0 };
                let mut w = 0.0;
                let _ = ctx.run(egui::RawInput::default(), |ctx| {
                    let panel = egui::SidePanel::left("panel").default_width(300.0).show(ctx, |ui| {
                        egui::ScrollArea::vertical().show(ui, |ui| held(ui, |ui| ui.allocate_space(egui::vec2(ui.available_width() + 9.0, tall))));
                    });
                    w = panel.response.rect.width();
                });
                w
            })
            .collect();
        assert!(widths.iter().all(|w| *w == widths[0]) && widths[0] >= 300.0, "{widths:?}");
    }

    /// A slider that is only looked at leaves its value as it is, however
    /// fine, and says nothing changed; its zero is written short.
    #[test]
    fn a_slider_drawn_is_no_edit() {
        let ctx = egui::Context::default();
        let (mut fine, mut whole, mut touched) = (0.000_123_45f32, 7u32, false);
        for _ in 0..3 {
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    props(ui, "rows", |ui| {
                        touched |= slider(ui, "fine", "", &mut fine, 0.0..=0.05, true);
                        touched |= slider_if(ui, false, "greyed out", "", &mut fine, 0.0..=0.05, true);
                        touched |= slider(ui, "whole", "", &mut whole, 0..=16, false);
                    });
                });
            });
        }
        assert_eq!((fine, whole, touched), (0.000_123_45, 7, false));
        assert_eq!((number(0.0, 6..=15), number(0.0, 2..=15), number(4.0, 0..=0)), ("0.0000".into(), "0.00".into(), "4".into()));
        assert_eq!(number(0.000_123_45, 6..=15), "0.00012345");
    }

    /// Text of every kind can be read on every surface it stands on: 4.5 to
    /// 1, what WCAG asks of small text.
    #[test]
    fn text_can_be_read() {
        assert!((contrast(Color32::WHITE, Color32::BLACK) - 21.0).abs() < 0.01);
        let held_weak = Color32::from_rgb(
            (HELD_TEXT.r() as f32 * 0.7 + HELD.r() as f32 * 0.3) as u8,
            (HELD_TEXT.g() as f32 * 0.7 + HELD.g() as f32 * 0.3) as u8,
            (HELD_TEXT.b() as f32 * 0.7 + HELD.b() as f32 * 0.3) as u8,
        );
        for (what, text, on) in [
            ("weak, a field", WEAK, FIELD),
            ("weak, a panel", WEAK, PANEL),
            ("weak, a window", WEAK, RAISED),
            ("weak, a list's row under the pointer", WEAK, CONTROL),
            ("keys, a menu's lit entry", WEAK_LIT, LIT),
            ("keys, an entry that is on", WEAK_LIT, HELD),
            ("held", HELD_TEXT, HELD),
            ("a held row's kind", held_weak, HELD),
            ("a link", QUANTITY, PANEL),
            ("a warning", WARN, RAISED),
            ("an error", ERROR, PANEL),
            ("the main button", Color32::from_gray(0x16), ACCENT),
        ] {
            let k = contrast(text, on);
            assert!(k >= 4.5, "{what}: {k:.2}");
        }
    }
}

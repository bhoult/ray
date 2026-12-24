//! Game mode's instruments over the view: the crosshair, the gravity gun's
//! ring, the rocket's gauge, the walker's height, and the keys for a while.

use super::{App, game, length_text, physics, style};
use eframe::egui::{self, Color32, CornerRadius, FontId, Painter, Rect, Stroke, StrokeKind, pos2, vec2};

/// Seconds the keys show, and fade over.
const HINT_SECS: f32 = 7.0;
const HINT_FADE: f32 = 0.8;

/// What the keys do, for the hint: key cap, meaning.
const HINT: [&[(&str, &str)]; 2] = [
    &[("W A S D", "walk or swim"), ("Shift", "run"), ("Space", "jump"), ("R F", "grow, shrink"), ("O", "get out when stuck"), ("Tab / Esc", "back to editing")],
    &[("Left button", "gravity gun, hold to charge"), ("Right button", "rocket"), ("Middle button", "new floor"), ("L", "headlight"), ("N", "sound"), ("F10", "record"), ("F1", "these keys again")],
];

/// How much of the hint shows `age` seconds after it was called up.
fn hint_shows(age: f32) -> f32 {
    ((HINT_SECS + HINT_FADE - age) / HINT_FADE).clamp(0.0, 1.0)
}

/// Text on a soft dark plate, readable over any picture.
fn text(p: &Painter, at: egui::Pos2, align: egui::Align2, s: &str, size: f32, col: Color32) -> Rect {
    let g = p.layout_no_wrap(s.to_string(), FontId::proportional(size), col);
    let r = align.anchor_size(at, g.size());
    let plate = r.expand2(vec2(6.0, 1.0));
    p.rect_filled(plate, CornerRadius::same(4), Color32::from_black_alpha((col.a() as f32 * 0.38) as u8));
    p.galley(r.min, g, col);
    plate
}

impl App {
    /// The gravity gun on the crosshair: while it charges, a ring filling
    /// round it (amber to white-hot, its strength beside it); when it fires,
    /// a beam from below the view to the crosshair, fading.
    fn gun_sight(&self, p: &Painter, r: Rect, c: egui::Pos2) {
        if let Some(t0) = self.gun {
            let k = ((self.now() - t0) as f32 / physics::GUN_CHARGE).min(1.0);
            let ring = |a0: f32, a1: f32, w: f32, col: Color32| {
                let n = ((a1 - a0) * 40.0).ceil().max(2.0) as usize;
                let pts: Vec<egui::Pos2> = (0..=n)
                    .map(|i| {
                        let a = a0 + (a1 - a0) * i as f32 / n as f32 - std::f32::consts::FRAC_PI_2;
                        c + vec2(a.cos(), a.sin()) * 20.0
                    })
                    .collect();
                p.add(egui::Shape::line(pts, Stroke::new(w, col)));
            };
            ring(0.0, std::f32::consts::TAU, 4.0, Color32::from_black_alpha(110));
            let hot = Color32::from_rgb(255, (150.0 + 105.0 * k) as u8, (40.0 + 200.0 * k * k) as u8);
            ring(0.0, std::f32::consts::TAU * k.max(0.02), 2.5, hot);
            let strength = 0.1 + 0.9 * k;
            text(p, c + vec2(28.0, 0.0), egui::Align2::LEFT_CENTER, &format!("{:.0}%", strength * 100.0), 12.0, hot);
        }
        if let Some(t) = self.gun_shot {
            let age = (self.now() - t) as f32;
            if age < 0.2 {
                let a = (255.0 * (1.0 - age / 0.2)) as u8;
                let from = pos2(c.x + r.width() * 0.12, r.bottom());
                p.line_segment([from, c], Stroke::new(6.0, Color32::from_rgba_unmultiplied(255, 150, 40, a / 3)));
                p.line_segment([from, c], Stroke::new(2.0, Color32::from_rgba_unmultiplied(255, 230, 180, a)));
                p.circle_filled(c, 6.0 + 30.0 * age, Color32::from_rgba_unmultiplied(255, 180, 60, a / 2));
            }
        }
    }

    /// Game mode's rocket gauge (bottom right), there while the rocket has
    /// any power (`k`: how much of the gauge shows): it fills as that builds
    /// up, from amber to red, with a tick where its push holds the walker up
    /// at this lean under this gravity: above it, it climbs.
    fn rocket_meter(&self, p: &Painter, r: Rect, g: &game::Game, k: f32) {
        if k <= 0.0 {
            return;
        }
        let white = |a: f32| Color32::from_white_alpha((a * k) as u8);
        let (w, h) = (6.0, 150.0);
        let bar = Rect::from_min_size(pos2(r.right() - 34.0 - w, r.bottom() - 44.0 - h), vec2(w, h));
        p.rect_filled(bar.expand(1.5), CornerRadius::same(4), Color32::from_black_alpha((120.0 * k) as u8));
        p.rect_stroke(bar.expand(1.5), CornerRadius::same(4), Stroke::new(1.0, white(70.0)), StrokeKind::Outside);
        let power = g.power.clamp(0.0, 1.0) as f32;
        if power > 0.0 {
            let mix = |a: u8, b: u8| (a as f32 + (b as f32 - a as f32) * power) as u8;
            let col = Color32::from_rgb(255, mix(196, 70), mix(64, 24)).gamma_multiply(k);
            p.rect_filled(Rect::from_min_max(pos2(bar.left(), bar.bottom() - bar.height() * power), bar.max), CornerRadius::same(3), col);
        }
        if g.lift <= 1.0 {
            let y = bar.bottom() - bar.height() * g.lift as f32;
            p.line_segment([pos2(bar.left() - 7.0, y), pos2(bar.right() + 5.0, y)], Stroke::new(1.5, white(255.0)));
            text(p, pos2(bar.left() - 11.0, y), egui::Align2::RIGHT_CENTER, "lifts", 11.5, white(225.0));
        }
        text(p, pos2(bar.center().x, bar.bottom() + 8.0), egui::Align2::CENTER_TOP, &format!("{:.0}%", power * 100.0), 12.0, white(235.0));
    }

    /// The keys, in a line or two at the foot of the view, `k` of them there;
    /// where they are.
    fn keys_hint(&self, p: &Painter, r: Rect, k: f32) -> Rect {
        let a = |v: f32| (v * k) as u8;
        let cap = FontId::proportional(11.5);
        let say = FontId::proportional(12.5);
        // (each key with its meaning kept whole; lines as the width allows)
        let mut lines: Vec<(f32, Vec<_>)> = Vec::new();
        for part in HINT {
            let mut line = (0.0, Vec::new());
            for (key, does) in part {
                let key = p.layout_no_wrap(key.to_string(), cap.clone(), Color32::from_white_alpha(a(240.0)));
                let does = p.layout_no_wrap(does.to_string(), say.clone(), Color32::from_white_alpha(a(215.0)));
                let w = key.size().x + 12.0 + 6.0 + does.size().x + 18.0;
                if line.0 + w > r.width() - 60.0 && line.0 > 0.0 {
                    lines.push(std::mem::take(&mut line));
                }
                line.0 += w;
                line.1.push((key, does, w));
            }
            lines.push(line);
        }
        let (row, pad) = (26.0, 10.0);
        let w = lines.iter().map(|l| l.0).fold(0.0, f32::max) - 18.0;
        let panel = Rect::from_center_size(pos2(r.center().x, r.bottom() - 22.0 - pad - row * lines.len() as f32 * 0.5), vec2(w + 2.0 * pad + 8.0, row * lines.len() as f32 + 2.0 * pad - 4.0));
        p.rect_filled(panel, CornerRadius::same(8), Color32::from_black_alpha(a(150.0)));
        let mut y = panel.top() + pad - 2.0 + row * 0.5;
        for (w, items) in lines {
            let mut x = panel.center().x - (w - 18.0) * 0.5;
            for (key, does, w) in items {
                let r = Rect::from_min_size(pos2(x, y - 9.0), vec2(key.size().x + 12.0, 18.0));
                p.rect_filled(r, CornerRadius::same(3), Color32::from_white_alpha(a(28.0)));
                p.rect_stroke(r, CornerRadius::same(3), Stroke::new(1.0, Color32::from_white_alpha(a(70.0))), StrokeKind::Inside);
                p.galley(r.center() - key.size() * 0.5, key, Color32::WHITE);
                p.galley(pos2(r.right() + 6.0, y - does.size().y * 0.5), does, Color32::WHITE);
                x += w;
            }
            y += row;
        }
        panel
    }

    /// Game mode's crosshair, the walker's height and, for a while, the keys.
    pub(super) fn game_hud(&self, ui: &egui::Ui) {
        let Some(g) = &self.game else { return };
        let p = ui.painter();
        let r = self.view_rect;
        let c = r.center();
        // (amber over something the gravity gun can move)
        let near = ui.ctx().animate_bool_with_time(egui::Id::new("gun target"), self.gun_target, 0.1);
        let lit = Color32::from_white_alpha(225).lerp_to_gamma(style::ACCENT, near);
        let (gap, len) = (4.0 + 2.0 * near, 6.0);
        for (w, col) in [(4.0, Color32::from_black_alpha(130)), (2.0, lit)] {
            for d in [vec2(1.0, 0.0), vec2(-1.0, 0.0), vec2(0.0, 1.0), vec2(0.0, -1.0)] {
                let over = (w - 2.0) * 0.5;
                p.line_segment([c + d * (gap - over), c + d * (gap + len + over)], Stroke::new(w, col));
            }
        }
        p.circle_filled(c, 1.8, Color32::from_black_alpha(120));
        p.circle_filled(c, 1.1, lit);
        self.gun_sight(p, r, c);
        // (the walker's line stands over the keys while they show, and comes
        // down as they fade: what it says of swimming would run under them)
        let hint = hint_shows(g.since.elapsed().as_secs_f32());
        let foot = r.bottom() - 18.0;
        let over = if hint > 0.0 { self.keys_hint(p, r, hint).top() - 10.0 } else { foot };
        let at = pos2(r.left() + 20.0, foot + (over - foot) * hint);
        let tall = text(p, at, egui::Align2::LEFT_BOTTOM, &format!("{} tall", length_text(g.height)), 14.0, Color32::from_white_alpha(235));
        let mut now: Vec<String> = Vec::new();
        if g.jetting {
            now.push(match g.lean.to_degrees().round() {
                d if d > 0.0 => format!("rocket, leaning {d}° forward"),
                d if d < 0.0 => format!("rocket, leaning {}° back", -d),
                _ => "rocket".into(),
            });
        } else if g.diving {
            now.push("diving: look and W A S D to swim, Space swims up".into());
        } else if g.wet > 0.3 && !g.grounded {
            now.push("swimming: Space kicks up, looking down dives; swim into rock to climb out".into());
        }
        if self.run_on {
            now.push("running".into());
        }
        if !now.is_empty() {
            text(p, pos2(at.x, tall.top() - 4.0), egui::Align2::LEFT_BOTTOM, &now.join(", "), 12.5, Color32::from_white_alpha(205));
        }
        let power = ui.ctx().animate_bool_with_time(egui::Id::new("rocket gauge"), g.power > 0.0 || g.jetting, 0.25);
        self.rocket_meter(p, r, g, power);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_keys_fade() {
        assert_eq!(hint_shows(0.0), 1.0);
        assert_eq!(hint_shows(HINT_SECS), 1.0);
        assert!((0.1..0.9).contains(&hint_shows(HINT_SECS + HINT_FADE * 0.5)));
        assert_eq!(hint_shows(HINT_SECS + HINT_FADE), 0.0);
    }
}

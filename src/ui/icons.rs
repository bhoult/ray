//! The interface's icons, drawn by the painter: strokes on a 16 x 16 grid,
//! scaled to where they go, so they are as sharp at any size of the
//! interface and in one weight (font symbols came from three fonts, each
//! with its own size and baseline).

use super::style;
use eframe::egui::{self, Color32, CornerRadius, Painter, Pos2, Rect, Shape, Stroke, StrokeKind, Vec2, pos2, vec2};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Icon {
    Move,
    Rotate,
    Scale,
    Drop,
    Reset,
    Pause,
    Play,
    Walk,
    Eye,
    EyeOff,
    Folder,
    Up,
    Search,
    Sun,
    Close,
    Chevron,
    ChevronUp,
    Film,
    Check,
    Warn,
    Info,
}

/// `icon` in the middle of `r`, as large as its shorter side.
pub fn paint(p: &Painter, r: Rect, icon: Icon, col: Color32) {
    let k = r.width().min(r.height()) / 16.0;
    let o = r.center() - vec2(8.0, 8.0) * k;
    let at = |x: f32, y: f32| -> Pos2 { o + vec2(x, y) * k };
    let st = Stroke::new((1.4 * k).max(1.0), col);
    let line = |pts: &[(f32, f32)]| {
        p.add(Shape::line(pts.iter().map(|&(x, y)| at(x, y)).collect(), st));
    };
    let solid = |pts: &[(f32, f32)]| {
        p.add(Shape::convex_polygon(pts.iter().map(|&(x, y)| at(x, y)).collect(), col, Stroke::NONE));
    };
    // (degrees, clockwise on the screen from the right)
    let arc = |cx: f32, cy: f32, radius: f32, from: f32, to: f32| {
        let n = 20;
        let pts = (0..=n)
            .map(|i| {
                let a = (from + (to - from) * i as f32 / n as f32).to_radians();
                at(cx + radius * a.cos(), cy + radius * a.sin())
            })
            .collect();
        p.add(Shape::line(pts, st));
    };
    match icon {
        Icon::Move => {
            line(&[(8.0, 2.0), (8.0, 14.0)]);
            line(&[(2.0, 8.0), (14.0, 8.0)]);
            for (a, b, c) in [((6.0, 4.0), (8.0, 1.6), (10.0, 4.0)), ((6.0, 12.0), (8.0, 14.4), (10.0, 12.0)), ((4.0, 6.0), (1.6, 8.0), (4.0, 10.0)), ((12.0, 6.0), (14.4, 8.0), (12.0, 10.0))] {
                line(&[a, b, c]);
            }
        }
        Icon::Rotate => {
            arc(8.0, 8.0, 5.6, -60.0, 220.0);
            line(&[(1.4, 6.6), (3.7, 4.4), (6.0, 6.6)]);
        }
        Icon::Scale => {
            p.rect_stroke(Rect::from_min_max(at(2.0, 8.0), at(8.0, 14.0)), CornerRadius::ZERO, st, StrokeKind::Middle);
            line(&[(8.6, 7.4), (13.6, 2.4)]);
            line(&[(9.8, 2.2), (13.8, 2.2), (13.8, 6.2)]);
        }
        Icon::Drop => {
            line(&[(8.0, 1.8), (8.0, 10.0)]);
            line(&[(4.8, 7.0), (8.0, 10.2), (11.2, 7.0)]);
            line(&[(2.6, 13.6), (13.4, 13.6)]);
        }
        Icon::Reset => {
            arc(8.2, 8.4, 5.2, -150.0, 130.0);
            line(&[(3.0, 2.2), (3.4, 6.0), (7.2, 5.6)]);
        }
        Icon::Pause => {
            for x in [4.4, 9.4] {
                p.rect_filled(Rect::from_min_max(at(x, 3.4), at(x + 2.4, 12.6)), CornerRadius::ZERO, col);
            }
        }
        Icon::Play => solid(&[(4.6, 2.8), (13.0, 8.0), (4.6, 13.2)]),
        Icon::Walk => {
            p.circle_filled(at(8.8, 2.6), 1.7 * k, col);
            line(&[(8.2, 5.4), (7.4, 9.4), (10.0, 11.6), (10.4, 14.6)]);
            line(&[(7.4, 9.4), (6.4, 12.2), (4.0, 14.4)]);
            line(&[(4.4, 8.4), (5.6, 6.0), (8.2, 5.4), (10.2, 7.6), (12.4, 8.2)]);
        }
        Icon::Eye | Icon::EyeOff => {
            let lid = |s: f32| -> Vec<Pos2> { (0..=16).map(|i| i as f32 / 16.0).map(|t| at(1.4 + 13.2 * t, 8.0 - s * 4.4 * (std::f32::consts::PI * t).sin())).collect() };
            p.add(Shape::line(lid(1.0), st));
            p.add(Shape::line(lid(-1.0), st));
            if icon == Icon::Eye {
                p.circle_filled(at(8.0, 8.0), 2.1 * k, col);
            } else {
                line(&[(3.0, 13.4), (13.0, 2.6)]);
            }
        }
        Icon::Folder => line(&[(1.8, 12.8), (1.8, 3.6), (6.2, 3.6), (7.8, 5.4), (14.2, 5.4), (14.2, 12.8), (1.8, 12.8)]),
        Icon::Up => {
            line(&[(8.0, 13.6), (8.0, 3.0)]);
            line(&[(4.0, 6.8), (8.0, 2.8), (12.0, 6.8)]);
        }
        Icon::Search => {
            p.circle_stroke(at(6.8, 6.8), 4.4 * k, st);
            line(&[(10.2, 10.2), (14.0, 14.0)]);
        }
        Icon::Sun => {
            p.circle_filled(at(8.0, 8.0), 2.9 * k, col);
            for i in 0..8 {
                let (s, c) = (i as f32 * std::f32::consts::FRAC_PI_4).sin_cos();
                line(&[(8.0 + 4.7 * c, 8.0 + 4.7 * s), (8.0 + 6.6 * c, 8.0 + 6.6 * s)]);
            }
        }
        Icon::Close => {
            line(&[(4.0, 4.0), (12.0, 12.0)]);
            line(&[(12.0, 4.0), (4.0, 12.0)]);
        }
        Icon::Chevron => line(&[(4.0, 6.2), (8.0, 10.2), (12.0, 6.2)]),
        Icon::ChevronUp => line(&[(4.0, 9.8), (8.0, 5.8), (12.0, 9.8)]),
        Icon::Film => {
            p.rect_stroke(Rect::from_min_max(at(1.6, 3.4), at(10.4, 12.6)), CornerRadius::same(1), st, StrokeKind::Middle);
            solid(&[(11.6, 7.0), (14.8, 4.8), (14.8, 11.2), (11.6, 9.0)]);
        }
        Icon::Check => line(&[(3.0, 8.4), (6.6, 12.0), (13.2, 4.4)]),
        Icon::Warn => {
            line(&[(8.0, 2.0), (14.4, 13.4), (1.6, 13.4), (8.0, 2.0)]);
            line(&[(8.0, 6.2), (8.0, 9.6)]);
            p.circle_filled(at(8.0, 11.6), 0.9 * k, col);
        }
        Icon::Info => {
            p.circle_stroke(at(8.0, 8.0), 6.2 * k, st);
            line(&[(8.0, 7.4), (8.0, 11.4)]);
            p.circle_filled(at(8.0, 4.9), 0.95 * k, col);
        }
    }
}

/// The colours of a button's face and of what is on it.
fn face(ui: &egui::Ui, resp: &egui::Response, on: bool) -> (Color32, Color32) {
    let v = ui.visuals();
    if !ui.is_enabled() {
        (Color32::TRANSPARENT, v.weak_text_color())
    } else if on {
        (style::HELD, style::HELD_TEXT)
    } else if resp.is_pointer_button_down_on() {
        (v.widgets.active.weak_bg_fill, v.strong_text_color())
    } else {
        let k = ui.ctx().animate_bool_responsive(resp.id.with("lit"), resp.hovered() || resp.has_focus());
        (v.widgets.hovered.weak_bg_fill.gamma_multiply(k), v.text_color().lerp_to_gamma(v.strong_text_color(), k))
    }
}

/// A square button of an icon alone, `side` points wide (its name goes in
/// the hover text).
pub fn tool(ui: &mut egui::Ui, icon: Icon, name: &str, on: bool, side: f32) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(side), egui::Sense::click());
    resp.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::Button, ui.is_enabled(), on, name));
    if ui.is_rect_visible(rect) {
        let (fill, col) = face(ui, &resp, on);
        ui.painter().rect_filled(rect, CornerRadius::same(4), fill);
        paint(ui.painter(), Rect::from_center_size(rect.center(), Vec2::splat((side * 0.58).round())), icon, col);
    }
    resp
}

/// A flat button of an icon and its name.
pub fn button(ui: &mut egui::Ui, icon: Icon, name: &str, on: bool) -> egui::Response {
    let font = egui::TextStyle::Button.resolve(ui.style());
    let g = ui.painter().layout_no_wrap(name.to_string(), font, Color32::PLACEHOLDER);
    let h = ui.spacing().interact_size.y;
    let (rect, resp) = ui.allocate_exact_size(vec2(g.size().x + 14.0 + 6.0 + 14.0, h), egui::Sense::click());
    resp.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::Button, ui.is_enabled(), on, name));
    if ui.is_rect_visible(rect) {
        let (fill, col) = face(ui, &resp, on);
        ui.painter().rect_filled(rect, CornerRadius::same(4), fill);
        paint(ui.painter(), Rect::from_center_size(pos2(rect.left() + 14.0, rect.center().y), Vec2::splat(13.0)), icon, col);
        ui.painter().galley(pos2(rect.left() + 26.0, rect.center().y - g.size().y * 0.5), g, col);
    }
    resp
}

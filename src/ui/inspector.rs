//! The scene panel: the outliner (objects with what they cost, the selected
//! object's tree, lights, environment), the inspector of the selection (every
//! parameter, with its description on hover) and the material section.

use super::icons::{self, Icon};
use super::doc::{self, Selection};
use super::{App, materials, schema, style};
use crate::scene::json::MaterialDef;
use crate::scene::{sun_angles, sun_from_angles};
use eframe::egui;
use serde_json::{Value, json};
use std::ops::RangeInclusive;

/// Node fields the inspector shows in their own sections.
const OWN_SECTION: &[&str] = &[
    "type", "name", "position", "rotation", "scale", "material", "disabled", "shadow", "step", "bound", "friction", "bounce", "locked", "mass", "gravity",
    "child", "children",
];

/// Optional fields that can go back to automatic.
const OPTIONAL: &[&str] = &["cap", "snow_line", "sand_line", "count"];

/// Integer fields (everything else numeric is a float, however the file
/// happens to write it: `"radius": 1` must still edit as 1.2).
const INTEGER: &[&str] = &["iterations", "octaves", "seed", "resolution", "count", "detail", "degree", "max", "symmetry"];

/// Ranged fields whose slider is logarithmic (spanning orders of magnitude).
const LOG: &[&str] = &["resolution", "softness", "points"];


/// The inspector's node with its defaults filled in, for which object and
/// part, from which node.
pub(super) struct DefaultsCache {
    top: usize,
    sub: Vec<usize>,
    node: Value,
    full: Value,
}

/// An object's mass from its size or material, from which node and materials.
pub(super) struct MassCache {
    top: usize,
    node: Value,
    materials: Option<Value>,
    mass: f32,
    dense: bool,
}

/// The fields of a node that are nodes themselves: its members, the node it
/// modifies. They are edited in the tree, not in the node's own inspector.
const HELD: &[&str] = &["children", "child"];

/// A node for its inspector to edit: its own fields, and in place of what
/// it holds something small that reads as the same kind of thing (no
/// members, a sphere). The inspector copied the whole node every frame,
/// twice: with bonsai's tree selected, a megabyte of surfaces, 8 ms of
/// every frame of the window. The fields stay in their places, so the
/// edited node is written back in the order it would have had (`put_back`).
fn own_fields(node: &Value) -> Value {
    match node.as_object() {
        Some(o) => Value::Object(
            o.iter()
                .map(|(k, v)| {
                    let v = match k.as_str() {
                        "children" if v.is_array() => json!([]),
                        "child" if v.is_object() => json!({ "type": "sphere" }),
                        _ => v.clone(),
                    };
                    (k.clone(), v)
                })
                .collect(),
        ),
        None => node.clone(),
    }
}

/// The node `edited` (from `own_fields`) goes into the document in place of
/// `slot`, with what `slot` holds: moved, not copied.
fn put_back(slot: &mut Value, mut edited: Value) {
    for k in HELD {
        if let (Some(mine), Some(theirs)) = (edited.get_mut(*k), slot.get_mut(*k)) {
            *mine = theirs.take();
        }
    }
    *slot = edited;
}

/// The same node but perhaps for its position and rotation (compared in
/// place: writing both out to compare them cost more than the work kept).
fn same_but_pose(a: &Value, b: &Value) -> bool {
    let pose = |k: &str| k == "position" || k == "rotation";
    match (a.as_object(), b.as_object()) {
        (Some(a), Some(b)) => {
            a.iter().filter(|(k, _)| !pose(k)).count() == b.iter().filter(|(k, _)| !pose(k)).count()
                && a.iter().all(|(k, v)| pose(k) || b.get(k) == Some(v))
        }
        _ => a == b,
    }
}

fn round(x: f64) -> f64 {
    if x == 0.0 {
        return 0.0;
    }
    let p = 10f64.powi(4 - x.abs().log10().floor() as i32);
    (x * p).round() / p
}

/// Tests (RAY_TEST_SLIDE=key,points): where the field `key`'s number is on
/// the window, for the hook that drags it with the pointer.
fn test_slide_rect(ui: &egui::Ui, key: &str, rect: egui::Rect) {
    static KEY: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    let wanted = KEY.get_or_init(|| std::env::var("RAY_TEST_SLIDE").ok().and_then(|v| v.split(',').next().map(str::to_string)));
    if wanted.as_deref() == Some(key) {
        ui.ctx().data_mut(|d| d.insert_temp(egui::Id::new("test slide"), rect));
    }
}

fn float_drag(ui: &mut egui::Ui, x: &mut f64, key: &str, tip: &str) -> bool {
    let (lo, hi) = schema::field_range(key);
    let speed = if key == "rotation" { 0.5 } else { (x.abs() * 0.01).max(0.001) };
    let r = ui.add(egui::DragValue::new(x).speed(speed).range(lo..=hi).max_decimals(4)).on_hover_text(tip);
    if r.changed() {
        *x = round(*x);
    }
    r.changed()
}

/// A NURBS node's own knots after its points or degree changed: when they no
/// longer fit (points + degree + 1 of them), they go, for even spacing, and
/// the message says so. (Left in, they kept the object from compiling.)
fn fit_knots(n: &mut Value) -> Option<String> {
    let len = |v: Option<&Value>| v.and_then(Value::as_array).map(Vec::len);
    let deg = |v: Option<&Value>, i: Option<usize>, d: u64| {
        let v = match i {
            Some(i) => v.and_then(|v| v.get(i)),
            None => v,
        };
        v.and_then(Value::as_f64).map_or(d, |x| x.round().max(0.0) as u64) as usize
    };
    let o = n.as_object_mut()?;
    let mut out = Vec::new();
    match o.get("type").and_then(Value::as_str) {
        Some("revolve") => {
            let pts = len(o.get("profile")).unwrap_or(crate::scene::json::vase().len());
            let q = deg(o.get("degree"), None, 3);
            if len(o.get("knots")).is_some_and(|k| k != pts + q + 1) {
                o.remove("knots");
                out.push(format!("knots (now {pts} profile points of degree {q})"));
            }
        }
        Some("nurbs") => {
            let rows = o.get("points").and_then(Value::as_array);
            let (nu, nv) = match rows {
                Some(r) => (r.len(), r.first().and_then(Value::as_array).map_or(0, Vec::len)),
                None => (5, 5),
            };
            let (p, q) = (deg(o.get("degree"), Some(0), 3), deg(o.get("degree"), Some(1), 3));
            for (key, n, d) in [("knots_u", nu, p), ("knots_v", nv, q)] {
                if len(o.get(key)).is_some_and(|k| k != n + d + 1) {
                    o.remove(key);
                    out.push(format!("{key} (now {n} points of degree {d})"));
                }
            }
        }
        _ => {}
    }
    (!out.is_empty()).then(|| format!("{} no longer fitted: back to even spacing", out.join(" and ")))
}

/// Edits one field value of a node of type `ty`; returns whether it changed.
fn edit_value(ui: &mut egui::Ui, ty: &str, key: &str, v: &mut Value) -> bool {
    let tip = schema::field_desc(ty, key);
    let (lo, hi) = schema::field_range_for(ty, key);
    let ranged = lo > -1e8 && hi < 1e5;
    let optional = OPTIONAL.contains(&key);
    let mut clear = false;
    let integer = INTEGER.contains(&key) || schema::formula_param(ty, key).is_some_and(|p| p.whole);
    let changed = match v {
        Value::Number(n) if integer => {
            let mut x = n.as_f64().unwrap_or(0.0).round() as i64;
            let c = if ranged {
                ui.add(egui::Slider::new(&mut x, lo as i64..=hi as i64).logarithmic(LOG.contains(&key))).on_hover_text(tip).changed()
            } else {
                // (every integer field is a count or a seed: never negative)
                let r = ui.add(egui::DragValue::new(&mut x).speed(0.1).range(lo.max(0.0) as i64..=hi as i64)).on_hover_text(tip);
                test_slide_rect(ui, key, r.rect);
                r.changed()
            };
            if c {
                *v = json!(x);
            }
            c
        }
        Value::Number(n) if ranged => {
            let mut x = n.as_f64().unwrap_or(0.0);
            let c = ui.add(egui::Slider::new(&mut x, lo..=hi).logarithmic(LOG.contains(&key))).on_hover_text(tip).changed();
            if c {
                *v = json!(round(x));
            }
            c
        }
        Value::Number(n) => {
            let mut x = n.as_f64().unwrap_or(0.0);
            let c = ui.horizontal(|ui| {
                let c = float_drag(ui, &mut x, key, tip);
                if optional && ui.small_button("auto").on_hover_text("Go back to the automatic value.").clicked() {
                    clear = true;
                }
                c
            });
            if c.inner {
                *v = json!(x);
            }
            c.inner
        }
        Value::Bool(b) => ui.checkbox(b, "").on_hover_text(tip).changed(),
        Value::String(s) if key == "noise" => {
            let mut c = false;
            egui::ComboBox::from_id_salt(key)
                .selected_text(s.as_str())
                .show_ui(ui, |ui| {
                    for opt in ["eroded", "perlin", "ridged", "billow"] {
                        c |= ui.selectable_value(s, opt.to_string(), opt).changed();
                    }
                })
                .response
                .on_hover_text(tip);
            c
        }
        Value::String(s) if ty == "flame" && (key == "preset" || key == "palette") => {
            let opts: Vec<(&str, &str)> = if key == "preset" {
                crate::scene::flame::PRESETS.iter().map(|p| (p.0, p.1)).chain([("random", "A random system of 2 to 4 maps: every seed gives another.")]).collect()
            } else {
                crate::scene::flame::PALETTES.iter().map(|p| (p.0, "")).collect()
            };
            let mut c = false;
            egui::ComboBox::from_id_salt(("flame", key))
                .selected_text(s.as_str())
                .show_ui(ui, |ui| {
                    for (name, desc) in opts {
                        let r = ui.selectable_value(s, name.to_string(), name);
                        c |= if desc.is_empty() { r } else { r.on_hover_text(desc) }.changed();
                    }
                })
                .response
                .on_hover_text(tip);
            c
        }
        Value::String(s) if key == "pattern" => {
            let mut c = false;
            egui::ComboBox::from_id_salt(("pattern", ty))
                .selected_text(s.as_str())
                .show_ui(ui, |ui| {
                    for (name, _, desc) in crate::scene::tex::PATTERNS.iter().filter(|p| !["none", "terrain", "water"].contains(&p.0)) {
                        c |= ui.selectable_value(s, name.to_string(), *name).on_hover_text(*desc).changed();
                    }
                })
                .response
                .on_hover_text(tip);
            c
        }
        Value::String(s) => ui.text_edit_singleline(s).on_hover_text(tip).changed(),
        Value::Null => {
            let mut c = false;
            ui.horizontal(|ui| {
                // a repeat without a count goes on forever
                let (state, set, set_tip) = if key == "count" {
                    ("infinite", "limit", "Repeat only so many copies on each side.")
                } else {
                    ("auto", "set", "Override the automatic value.")
                };
                ui.label(state).on_hover_text(tip);
                if ui.small_button(set).on_hover_text(set_tip).clicked() {
                    *v = if key == "count" { json!([2, 0, 2]) } else { json!(0.0) };
                    c = true;
                }
            });
            c
        }
        Value::Array(a) if a.iter().all(Value::is_number) && (2..=4).contains(&a.len()) => {
            let colour = matches!(key, "rock" | "grass" | "snow" | "sand" | "color") && a.len() == 3;
            ui.horizontal(|ui| {
                let mut c = false;
                if colour {
                    let mut rgb = [0.0f32; 3];
                    for (i, x) in a.iter().enumerate() {
                        rgb[i] = x.as_f64().unwrap_or(0.0) as f32;
                    }
                    if ui.color_edit_button_rgb(&mut rgb).on_hover_text(tip).changed() {
                        for (i, x) in a.iter_mut().enumerate() {
                            *x = json!(round(rgb[i] as f64));
                        }
                        c = true;
                    }
                }
                for x in a.iter_mut() {
                    if integer {
                        let mut n = x.as_f64().unwrap_or(0.0).round() as i64;
                        if ui.add(egui::DragValue::new(&mut n).speed(0.1).range(lo.max(0.0) as i64..=hi.min(1000.0) as i64)).on_hover_text(tip).changed() {
                            *x = json!(n);
                            c = true;
                        }
                    } else {
                        let mut f = x.as_f64().unwrap_or(0.0);
                        if float_drag(ui, &mut f, key, tip) {
                            *x = json!(f);
                            c = true;
                        }
                    }
                }
                let (button, button_tip) = if key == "count" {
                    ("infinite", "Repeat forever along the repeated axes (no count).")
                } else {
                    ("auto", "Go back to the automatic value.")
                };
                if optional && ui.small_button(button).on_hover_text(button_tip).clicked() {
                    clear = true;
                }
                c
            })
            .inner
        }
        Value::Array(a) if key == "balls" => balls(ui, a, tip),
        Value::Array(a) if key == "profile" => profile(ui, a, tip),
        Value::Array(a) if key == "points" => {
            let cols = a.first().and_then(Value::as_array).map_or(0, Vec::len);
            ui.label(format!("{} x {cols} control points", a.len())).on_hover_text(tip);
            false
        }
        Value::Array(a) => {
            ui.label(format!("{} items", a.len())).on_hover_text(tip);
            false
        }
        Value::Object(_) => {
            ui.label("(object)").on_hover_text(tip);
            false
        }
    };
    if clear {
        *v = Value::Null;
        return true;
    }
    changed
}

/// The metaballs' list: centre and radius per ball, add and remove.
fn balls(ui: &mut egui::Ui, a: &mut Vec<Value>, tip: &str) -> bool {
    let mut changed = false;
    let mut remove = None;
    ui.vertical(|ui| {
        for (i, b) in a.iter_mut().enumerate() {
            ui.horizontal(|ui| {
                ui.label(format!("{i}")).on_hover_text(tip);
                if let Some(Value::Array(c)) = b.get_mut("center") {
                    for x in c.iter_mut() {
                        let mut f = x.as_f64().unwrap_or(0.0);
                        if float_drag(ui, &mut f, "", "Centre of the ball (x, y, z), in the node's coordinates.") {
                            *x = json!(f);
                            changed = true;
                        }
                    }
                }
                let mut r = b.get("radius").and_then(Value::as_f64).unwrap_or(0.5);
                if float_drag(ui, &mut r, "radius", "Radius of the ball (m).") {
                    b["radius"] = json!(r);
                    changed = true;
                }
                if ui.small_button("−").on_hover_text("Remove this ball.").clicked() {
                    remove = Some(i);
                }
            });
        }
        if ui.small_button("+ ball").on_hover_text("Add a ball next to the last one.").clicked() {
            let mut nb = a.last().cloned().unwrap_or(json!({"center": [0, 0.5, 0], "radius": 0.3}));
            if let Some(c) = nb.get("center").and_then(doc::as_vec3) {
                nb["center"] = doc::vec3([c[0] + 0.3, c[1], c[2]]);
            }
            a.push(nb);
            changed = true;
        }
    });
    if let Some(i) = remove
        && a.len() > 1
    {
        a.remove(i);
        changed = true;
    }
    changed
}

/// A revolve's profile: radius, height (and weight) per point, add and remove.
fn profile(ui: &mut egui::Ui, a: &mut Vec<Value>, tip: &str) -> bool {
    let mut changed = false;
    let mut remove = None;
    ui.vertical(|ui| {
        for (i, pt) in a.iter_mut().enumerate() {
            let Some(c) = pt.as_array_mut() else { continue };
            ui.horizontal(|ui| {
                ui.label(format!("{i}")).on_hover_text(tip);
                for (k, x) in c.iter_mut().enumerate() {
                    let what = ["Radius: the distance from the axis (m).", "Height (m).", "Weight: how hard this point pulls the curve (1 = normal)."];
                    let mut f = x.as_f64().unwrap_or(0.0);
                    if float_drag(ui, &mut f, "", what[k.min(2)]) {
                        *x = json!(f);
                        changed = true;
                    }
                }
                if ui.small_button("−").on_hover_text("Remove this point.").clicked() {
                    remove = Some(i);
                }
            });
        }
        if ui.small_button("+ point").on_hover_text("Add a point above the last one (a profile with its own knots needs them updated too).").clicked() {
            let mut np = a.last().cloned().unwrap_or(json!([0.3, 0.0]));
            if let Some(y) = np.get(1).and_then(Value::as_f64) {
                np[1] = json!(round(y + 0.1));
            }
            a.push(np);
            changed = true;
        }
    });
    if let Some(i) = remove
        && a.len() > 2
    {
        a.remove(i);
        changed = true;
    }
    changed
}

/// A row of the object list: the node at `path` in top-level object `top`
/// (an empty path: the object), how deep, its name and type (the type alone
/// as the name when it has none), whether it is hidden, has rows under it
/// and shows them, and can be hidden by itself.
struct OutlineRow {
    top: usize,
    path: Vec<usize>,
    /// the whole shape it stands for, whose tick shows or hides it and whose
    /// cost its bar is: its own node, or for the shape at the core of
    /// modifiers the outermost of them; none for those modifiers (they go
    /// with the shape they modify)
    whole: Option<Vec<usize>>,
    depth: usize,
    name: String,
    ty: String,
    hidden: bool,
    kids: bool,
    open: bool,
    can_hide: bool,
    /// with a filter: this row has the text (not: it is there for a row
    /// under it that has)
    found: bool,
}

/// The object list shows its filter from this many objects on.
const FILTER_FROM: usize = 10;

/// Of all the rows (every node's, as if all were open), those that `has`
/// says have the filter's text, and the rows each is under, in order.
fn outline_matching(mut rows: Vec<OutlineRow>, has: &dyn Fn(&OutlineRow) -> Option<bool>) -> Vec<OutlineRow> {
    let mut keep = vec![false; rows.len()];
    for i in 0..rows.len() {
        rows[i].found = has(&rows[i]).unwrap_or(false);
        if !rows[i].found {
            continue;
        }
        keep[i] = true;
        // the rows it is under: back up the list, each the nearest one a
        // level less deep, within its object
        let mut depth = rows[i].depth;
        for j in (0..i).rev() {
            if depth == 0 || rows[j].top != rows[i].top {
                break;
            }
            if rows[j].depth < depth {
                keep[j] = true;
                depth = rows[j].depth;
            }
        }
    }
    let mut keep = keep.into_iter();
    rows.retain(|_| keep.next().unwrap_or(false));
    rows
}

/// What modifier `n` changes (its one child); none when it is not a modifier.
fn modified(n: &Value) -> Option<&Value> {
    let ty = n.get("type").and_then(Value::as_str).unwrap_or("");
    n.get("child").filter(|_| schema::shape(ty).is_some_and(|s| s.category == "Modify"))
}

/// A node's name and type for its row: the type alone as the name when it
/// has none.
fn row_label(name: Option<&str>, ty: &str) -> (String, String) {
    match name {
        Some(name) => (name.to_string(), ty.to_string()),
        None => (ty.to_string(), String::new()),
    }
}

/// The rows of the object list: each object, and under the open ones their
/// parts and members, depth first. A modifier shows under what it modifies,
/// the other way round from the document (twist(bend(box)) is box ▸ bend ▸
/// twist), so an object that is modified heads its rows with the shape at
/// the core of its modifiers.
fn outline_rows(objects: &[Value], is_open: &dyn Fn(usize, &[usize]) -> bool) -> Vec<OutlineRow> {
    /// The rows of node `n` at `path`, `depth` deep: the shape at the core of
    /// its modifiers (itself, when it is not one), its parts or members, then
    /// the modifiers from the innermost out, each under the one before.
    fn walk(n: &Value, top: usize, path: Vec<usize>, depth: usize, can_hide: bool, is_open: &dyn Fn(usize, &[usize]) -> bool, out: &mut Vec<OutlineRow>) {
        // down the modifiers (outermost first) to the shape they change
        let mut mods = Vec::new();
        let (mut base, mut at) = (n, path.clone());
        while let Some(c) = modified(base) {
            mods.push((base, at.clone()));
            at.push(0);
            base = c;
        }
        let ty = base.get("type").and_then(Value::as_str).unwrap_or("?");
        // (the object's name is on its outermost node)
        let (name, ty) = row_label(n.get("name").and_then(Value::as_str).or_else(|| base.get("name").and_then(Value::as_str)), ty);
        let parts = doc::children(base);
        let kids = !parts.is_empty() || !mods.is_empty();
        let open = kids && is_open(top, &at);
        // (the whole is hidden: the outermost node)
        let hidden = n.get("disabled").and_then(Value::as_bool).unwrap_or(false);
        // (a list of them: a group's or a boolean's; an emitter has one object)
        let many = base.get("children").is_some();
        out.push(OutlineRow { top, path: at.clone(), whole: Some(path), depth, name, ty, hidden, kids, open, can_hide, found: false });
        if !open {
            return;
        }
        for (k, c) in parts.into_iter().enumerate() {
            let mut p = at.clone();
            p.push(k);
            walk(c, top, p, depth + 1, many, is_open, out);
        }
        // (a modifier cannot be hidden on its own, as the one child of the
        // one outside it could not: the shape at their core, ticked, shows or
        // hides them all)
        for (k, (m, p)) in mods.iter().enumerate().rev() {
            let ty = m.get("type").and_then(Value::as_str).unwrap_or("?");
            // (the outermost's name heads the rows)
            let (name, ty) = row_label(m.get("name").and_then(Value::as_str).filter(|_| k > 0), ty);
            let open = k > 0 && is_open(top, p);
            out.push(OutlineRow { top, path: p.clone(), whole: None, depth: depth + mods.len() - k, name, ty, hidden, kids: k > 0, open, can_hide: false, found: false });
            if !open {
                break;
            }
        }
    }
    let mut out = Vec::new();
    for (i, n) in objects.iter().enumerate() {
        walk(n, i, Vec::new(), 0, true, is_open, &mut out);
    }
    out
}

/// The rows of the object list a click can take in a run of them (not the
/// modifiers', which go with their shapes), and whether it does: with a
/// filter those it found, not what is there to show what they are in.
fn to_take(rows: &[OutlineRow], filtering: bool) -> Vec<(doc::Place, bool)> {
    rows.iter().filter(|r| r.whole.is_some()).map(|r| ((r.top, r.path.clone()), r.found || !filtering)).collect()
}

/// The node whose row the node at `path` of `objects[top]` shows under in
/// the object list (its doc path; none for a row at the top): a modifier's
/// is what it modifies, its child; anything else's is the node above the
/// modifiers it is at the core of (its doc parent, when it has none).
fn outline_parent(objects: &[Value], top: usize, path: &[usize]) -> Option<Vec<usize>> {
    let mut n = objects.get(top)?;
    let mut nodes = vec![n];
    for &k in path {
        n = doc::child(n, k)?;
        nodes.push(n);
    }
    if modified(n).is_some() {
        return Some([path, &[0]].concat());
    }
    // (up past the modifiers it is the core of)
    let mut up = path.len();
    while up > 0 && modified(nodes[up - 1]).is_some() {
        up -= 1;
    }
    (up > 0).then(|| path[..up - 1].to_vec())
}

/// The rows to open for the node at `path` to show in the object list: its
/// row's ancestors there (doc paths), the outermost first.
fn outline_ancestors(objects: &[Value], top: usize, path: &[usize]) -> Vec<Vec<usize>> {
    let mut up = Vec::new();
    let mut at = path.to_vec();
    while let Some(p) = outline_parent(objects, top, &at) {
        up.push(p.clone());
        at = p;
    }
    up.reverse();
    up
}

/// What stands beside a node's name over its parameters: its type, unless
/// that is its name, and what it is a part of (whose row in the list may be
/// far above it).
fn kind(ty: &str, name: &str, whole: Option<&Value>) -> String {
    let ty = if ty == name { "" } else { ty };
    let of = whole.map_or(String::new(), |w| format!("in {}", super::history::name_of(w)));
    [ty, &of].iter().filter(|s| !s.is_empty()).copied().collect::<Vec<_>>().join(" ")
}

/// How many nodes in `n`'s tree use the scene material `name`.
fn uses(n: &Value, name: &str) -> usize {
    let me = (n.get("material").and_then(Value::as_str) == Some(name)) as usize;
    me + doc::children(n).into_iter().map(|c| uses(c, name)).sum::<usize>()
}

impl App {
    pub(super) fn scene_panel(&mut self, ui: &mut egui::Ui) {
        self.outliner(ui);
        ui.separator();
        match self.sel.clone() {
            Selection::Node { top, sub } => self.node_inspector(ui, top, sub),
            Selection::Several(_) => self.several_inspector(ui),
            Selection::None => self.nothing_selected(ui),
        }
    }

    pub(super) fn add_menu(&mut self, ui: &mut egui::Ui) {
        for cat in schema::CATEGORIES {
            ui.menu_button(cat, |ui| {
                for s in schema::shapes().iter().filter(|s| s.category == cat) {
                    if ui.button(s.ty).on_hover_text(s.desc).clicked() {
                        self.add_object(s.ty);
                        ui.close();
                    }
                }
                // (the formula catalog's families, a menu each)
                if cat == "Fractals" {
                    ui.separator();
                    for fam in crate::formulas::CATEGORIES {
                        ui.menu_button(schema::family_label(fam), |ui| {
                            for s in schema::shapes().iter().filter(|s| s.category == fam) {
                                if ui.button(s.ty).on_hover_text(s.desc).clicked() {
                                    self.add_object(s.ty);
                                    ui.close();
                                }
                            }
                        });
                    }
                }
                if cat == "Landscape"
                    && ui
                        .button("checkerboard floor")
                        .on_hover_text("Flat ground with a checkerboard: a terrain of the flat kind, 2 km across, at height 0 under the camera.")
                        .clicked()
                {
                    self.add_floor();
                    ui.close();
                }
            });
        }
        if ui.button("light").on_hover_text("A light in front of the camera: a small glowing sphere that floats (drag it anywhere; set its emission, or its radius for softer shadows).").clicked() {
            self.add_light();
            ui.close();
        }
    }

    /// The cycles the objects' shares are of. (A frame the GPU traced alone has
    /// none of its own, and the costs are an earlier one's: their sum, then.)
    fn cycles_in_all(&self) -> f64 {
        self.stats.cycles.max(self.costs.iter().map(|c| c.cycles).sum()).max(1) as f64
    }

    fn outliner(&mut self, ui: &mut egui::Ui) {
        let mut click = None;
        style::title(ui, "Scene", |ui| {
            // (right to left)
            if ui
                .button("+ Light")
                .on_hover_text("Add a light in front of the camera: a small glowing sphere that floats. Any object whose material has emission is a light; this is just a ready-made one.")
                .clicked()
            {
                self.add_light();
            }
            ui.menu_button("+ Add", |ui| self.add_menu(ui))
                .response
                .on_hover_text("Add a shape in front of the camera (it drops onto whatever is there).");
        });
        // (the sun in the eyes' column, the name in line with the objects')
        let (rect, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width() - 4.0, 23.0), egui::Sense::click());
        resp.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::Button, true, self.show_env, "Environment"));
        style::row_fill(ui, rect, self.show_env, resp.hovered());
        let sun = egui::Rect::from_center_size(egui::pos2(rect.left() + 11.0, rect.center().y), egui::Vec2::splat(15.0));
        icons::paint(ui.painter(), sun, Icon::Sun, if self.show_env { style::HELD_TEXT } else { egui::Color32::from_gray(0xa4) });
        style::row_text(ui, rect.with_min_x(rect.left() + 40.0), "Environment", "sun, sky, fog, gravity", self.show_env, false);
        if resp
            .on_hover_text("The scene's sun, sky, time of day, light levels, fog, colours and gravity (in a window of their own).")
            .clicked()
        {
            self.show_env = !self.show_env;
        }
        // what each object cost in the last traced frame
        let total = self.cycles_in_all();
        // (of the scene the view shows: with an object shown alone, its own)
        let mut cost = vec![None; self.doc.objects().len()];
        for (i, o) in self.seen().objects.iter().enumerate() {
            // (a group's members add up)
            if let (Some(c), Some(slot)) = (self.costs.get(i), cost.get_mut(o.doc_index)) {
                let (share, evals, per) = slot.unwrap_or((0.0, 0, o.node_cycles.first().copied().unwrap_or(0.0)));
                *slot = Some((share + c.cycles as f64 / total, evals + c.evals, per));
            }
        }
        let max_share = cost.iter().flatten().map(|c| c.0).fold(0.0f64, f64::max).max(1e-9);
        // what each group member cost (it is an object of its own)
        let mut member_cost: std::collections::HashMap<(usize, Vec<usize>), f64> = std::collections::HashMap::new();
        for (i, o) in self.seen().objects.iter().enumerate() {
            if !o.path.is_empty()
                && let Some(c) = self.costs.get(i)
            {
                *member_cost.entry((o.doc_index, o.path.clone())).or_insert(0.0) += c.cycles as f64 / total;
            }
        }
        // the rows that show: every top-level object, and the nodes of the
        // open ones (groups' members, booleans' parts, a shape's modifiers
        // under it), indented as a tree. A selection (a click in the view
        // too) opens the rows above it once, so that it shows; they can be
        // closed again
        let ctx = ui.ctx().clone();
        let open_id = |top: usize, path: &[usize]| egui::Id::new(("outline", top, path.to_vec()));
        let revealed = egui::Id::new("outline revealed");
        let mut reveal = false;
        // (of several, the one picked last)
        let last = self.sel.last();
        if let Some((top, sub)) = &last
            && ctx.data(|d| d.get_temp::<Selection>(revealed)).as_ref() != Some(&self.sel)
        {
            for p in outline_ancestors(self.doc.objects(), *top, sub) {
                ctx.data_mut(|d| d.insert_temp(open_id(*top, &p), true));
            }
            ctx.data_mut(|d| d.insert_temp(revealed, self.sel.clone()));
            reveal = true;
        }
        let is_open = |top: usize, path: &[usize]| ctx.data(|d| d.get_temp::<bool>(open_id(top, path))).unwrap_or(false);
        // with a filter: of every row there is (as if all were open), those
        // with the text in their name, type or material, under their own
        let needle = self.outline_filter.trim().to_lowercase();
        let filtering = !needle.is_empty();
        let rows = if filtering {
            let objects = self.doc.objects();
            outline_matching(outline_rows(objects, &|_, _| true), &|r| -> Option<bool> {
                // (the node's own material, by its name in the scene's materials)
                let node = r.path.iter().try_fold(objects.get(r.top)?, |n, &k| doc::child(n, k));
                let material = node.and_then(|n| n.get("material")).and_then(Value::as_str).unwrap_or("");
                Some([r.name.as_str(), r.ty.as_str(), material].iter().any(|t| t.to_lowercase().contains(&needle)))
            })
        } else {
            outline_rows(self.doc.objects(), &is_open)
        };
        let found = if filtering { rows.iter().filter(|r| r.found).count() } else { 0 };
        let mut toggle: Option<(usize, Vec<usize>)> = None;
        let mut flip: Option<(usize, Vec<usize>, bool)> = None;
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            let count = if filtering { format!("Objects ({found} found)") } else { format!("Objects ({})", self.doc.objects().len()) };
            ui.label(egui::RichText::new(count).font(style::strong(13.0)).color(ui.visuals().strong_text_color()))
                .on_hover_text("Top-level objects, and inside them (the arrow opens one) the members of groups, the parts of booleans and the modifiers of a shape, each modifier under what it modifies: click one to edit it, tick to show or hide it (a modifier goes with its shape). Shift + click (or Ctrl + click) adds one or takes it away, Ctrl + Shift + click adds all up to it.");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add_space(4.0);
                style::note(ui, "CPU cost").on_hover_text("Each object's share of the last frame's CPU time (intersections, shadows, AO, normals); a group's members each have their own.");
            });
        });
        // the filter: there when the list is long enough to look through
        // (or has one set)
        if self.doc.objects().len() >= FILTER_FROM || !self.outline_filter.is_empty() {
            ui.horizontal(|ui| {
                let clear_w = if self.outline_filter.is_empty() { 0.0 } else { 26.0 };
                let field = egui::TextEdit::singleline(&mut self.outline_filter).hint_text("Filter by name, type or material").margin(egui::Margin::symmetric(7, 3)).desired_width(ui.available_width() - clear_w - 8.0);
                let r = ui.add(field).on_hover_text("Show only the objects and parts with this in their name, type or material name, under the objects they belong to. Esc clears it.");
                if r.has_focus() && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                    self.outline_filter.clear();
                }
                if !self.outline_filter.is_empty() && icons::tool(ui, Icon::Close, "Clear", false, 20.0).on_hover_text("Clear the filter: every object again.").clicked() {
                    self.outline_filter.clear();
                }
            });
        }
        let (bar_w, pct_w, eye_w, arrow_w, indent) = (40.0, 44.0, 22.0, 16.0, 14.0);
        let row_h = 23.0;
        // (a whole number of rows: the last one was cut through its middle)
        let shown = ((ui.ctx().content_rect().height() * 0.38).clamp(150.0, 560.0) / row_h).floor();
        // (and scrolled to it, a couple of rows down from the top)
        let mut list = egui::ScrollArea::vertical().id_salt("outliner").max_height(shown * row_h).auto_shrink([false, true]);
        if reveal
            && let Some((top, sub)) = &last
            && let Some(k) = rows.iter().position(|r| r.top == *top && r.path == *sub)
        {
            list = list.vertical_scroll_offset((k as f32 - 2.0).max(0.0) * row_h);
        }
        ui.scope(|ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            list.show_rows(ui, row_h, rows.len(), |ui, range| {
                for r in &rows[range] {
                    // (of several, a shape with modifiers is one with them)
                    let selected = self.sel.has(r.top, &r.path) || (self.sel.several() && r.whole.as_ref().is_some_and(|w| self.sel.has(r.top, w)));
                    let (rect, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width() - 4.0, row_h), egui::Sense::click());
                    let id = egui::Id::new(("outline row", r.top, &r.path));
                    super::script::mark(&ctx, &format!("row {}", r.name), rect);
                    let cell = |x: f32, w: f32| egui::Rect::from_min_size(egui::pos2(x, rect.top()), egui::vec2(w, row_h));
                    let eye = cell(rect.left(), eye_w);
                    let arrow = cell(eye.right() + indent * r.depth as f32, arrow_w);
                    let costs = rect.right() - bar_w - pct_w;
                    style::row_fill(ui, rect.shrink2(egui::vec2(0.0, 0.5)), selected, resp.contains_pointer());
                    // the eye shows or hides it (a shape's with its modifiers:
                    // they have none of their own)
                    let object = r.whole.as_ref().is_some_and(Vec::is_empty);
                    let tip = if object { "Show or hide this object (hidden objects are not compiled)." } else { "Show or hide this part (left out when hidden)." };
                    let why = if r.whole.is_none() { "A modifier shows and hides with the shape it modifies: use that one's eye." } else { "What an emitter sends out shows and hides with the emitter." };
                    let look = ui.interact(eye, id.with("eye"), if r.can_hide { egui::Sense::click() } else { egui::Sense::hover() });
                    look.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::Checkbox, r.can_hide, !r.hidden, &r.name));
                    let grey = |g: u8| egui::Color32::from_gray(g);
                    if r.can_hide {
                        let col = if look.hovered() { grey(0xf0) } else if selected { style::HELD_TEXT.gamma_multiply(0.8) } else if r.hidden { grey(0x9a) } else { grey(0x6c) };
                        icons::paint(ui.painter(), egui::Rect::from_center_size(eye.center(), egui::Vec2::splat(14.0)), if r.hidden { Icon::EyeOff } else { Icon::Eye }, col);
                    }
                    if look.on_hover_text(if r.can_hide { tip } else { why }).clicked()
                        && let Some(w) = &r.whole
                    {
                        toggle = Some((r.top, w.clone()));
                    }
                    // open / close (a node with parts or members)
                    if r.kids && !filtering {
                        let fold = ui.interact(arrow, id.with("fold"), egui::Sense::click());
                        let k = ctx.animate_bool(id.with("turn"), r.open);
                        let (s, c) = (std::f32::consts::FRAC_PI_2 * (k - 1.0)).sin_cos();
                        let at = |x: f32, y: f32| arrow.center() + egui::vec2(x * c - y * s, x * s + y * c);
                        let col = if fold.hovered() { grey(0xf0) } else if selected { style::HELD_TEXT } else { grey(0x9a) };
                        ui.painter().add(egui::Shape::line(vec![at(-3.3, -1.7), at(0.0, 1.7), at(3.3, -1.7)], egui::Stroke::new(1.5, col)));
                        if fold.on_hover_text(if r.open { "Close: hide its parts and modifiers" } else { "Open: show its parts and modifiers" }).clicked() {
                            flip = Some((r.top, r.path.clone(), !r.open));
                        }
                    }
                    let desc = schema::shape(if r.ty.is_empty() { &r.name } else { &r.ty }).map(|s| s.desc).unwrap_or("");
                    // (a row that is only there for what is under it: dim, as a hidden one)
                    let words = egui::Rect::from_min_max(egui::pos2(arrow.right() + 2.0, rect.top()), egui::pos2(costs - 6.0, rect.bottom()));
                    style::row_text(ui, words, &r.name, &r.ty, selected, r.hidden || (filtering && !r.found));
                    // the cost: an object's (its members' summed), a member's own,
                    // or, for a part of a shape (a modifier too), its share of
                    // the shape's
                    let share = match &r.whole {
                        Some(w) if w.is_empty() => cost.get(r.top).copied().flatten().map(|c| c.0),
                        Some(w) => member_cost.get(&(r.top, w.clone())).copied(),
                        None => None,
                    };
                    let mut hover = desc.to_string();
                    if let Some(share) = share {
                        let bar = egui::Rect::from_center_size(egui::pos2(costs + bar_w * 0.5, rect.center().y), egui::vec2(bar_w, 4.0));
                        let p = ui.painter();
                        p.rect_filled(bar, egui::CornerRadius::same(2), egui::Color32::from_white_alpha(16));
                        // (a sliver at least, for what cost anything)
                        let w = (bar.width() * (share / max_share) as f32).max(if share >= 0.0005 { 1.5 } else { 0.0 });
                        p.rect_filled(egui::Rect::from_min_size(bar.min, egui::vec2(w, bar.height())), egui::CornerRadius::same(2), style::QUANTITY);
                        let col = if selected { style::HELD_TEXT } else if share < 0.0005 { grey(0x8c) } else { grey(0xb6) };
                        p.text(egui::pos2(rect.right() - 5.0, rect.center().y), egui::Align2::RIGHT_CENTER, format!("{:.1}%", share * 100.0), egui::FontId::proportional(11.5), col);
                        hover.push_str(&format!("\n\n{:.1}% of the last frame's CPU time", share * 100.0));
                        if object
                            && let Some((_, evals, est)) = cost.get(r.top).copied().flatten()
                        {
                            hover.push_str(&format!("\n{evals} evaluations of 8 points\n≈{est:.0} cycles per evaluation (estimate)"));
                        }
                    } else if let Some(o) = self.scene.objects.iter().find(|o| o.doc_index == r.top && r.path.starts_with(&o.path))
                        && let Some(id) = o.node_id(&r.path[o.path.len()..])
                    {
                        let all = o.node_cycles.first().copied().unwrap_or(0.0).max(1e-6);
                        let mine = o.node_cycles.get(id).copied().unwrap_or(0.0);
                        hover.push_str(&format!("\n\n≈{:.0}% of its object's distance-evaluation cost ({mine:.0} of {all:.0} cycles per 8 points, measured per operation)", mine / all * 100.0));
                    }
                    if resp.on_hover_text(hover.trim_start()).clicked() {
                        click = Some((r.top, r.path.clone()));
                    }
                }
            });
        });
        if let Some((top, path, open)) = flip {
            ctx.data_mut(|d| d.insert_temp(open_id(top, &path), open));
        }
        if let Some((top, path)) = toggle {
            self.doc.checkpoint(true);
            if let Some(n) = self.doc.node_mut(top, &path).and_then(Value::as_object_mut) {
                let off = n.get("disabled").and_then(Value::as_bool).unwrap_or(false);
                if off {
                    n.remove("disabled");
                } else {
                    n.insert("disabled".into(), json!(true));
                }
            }
            self.doc.touch();
        }
        if let Some(at) = click {
            // Shift or Ctrl: one more, or one less; both: all from the one
            // picked last to this one
            let m = ctx.input(|i| i.modifiers);
            self.sel = if m.shift && m.command {
                let more = super::arrange::between(&to_take(&rows, filtering), last.as_ref(), &at);
                Selection::of(self.sel.places().into_iter().filter(|p| *p != at).chain(more.into_iter().filter(|p| *p != at)).chain([at.clone()]).collect())
            } else if m.shift || m.command {
                self.sel.toggled(at)
            } else {
                Selection::Node { top: at.0, sub: at.1 }
            };
            if m.shift || m.command {
                // (the rows stay where they are, for the next to be picked)
                ctx.data_mut(|d| d.insert_temp(revealed, self.sel.clone()));
                self.say_selected();
            }
        }
    }

    fn node_inspector(&mut self, ui: &mut egui::Ui, top: usize, sub: Vec<usize>) {
        let Some(node) = self.doc.node(top, &sub) else {
            self.sel = Selection::None;
            return;
        };
        let ty = node.get("type").and_then(Value::as_str).unwrap_or("?").to_string();
        let info = schema::shape(&ty);
        let name = node.get("name").and_then(Value::as_str).unwrap_or(&ty).to_string();
        let has_children = node.get("children").is_some_and(Value::is_array);
        // its own fields, to edit (what it holds stays where it is)
        let mut n = own_fields(node);
        let whole = sub.split_last().and_then(|(_, p)| self.doc.node(top, p));
        let kind = kind(&ty, &name, whole);
        style::title(ui, &name, |ui| {
            ui.label(egui::RichText::new(kind).color(ui.visuals().weak_text_color()));
        });
        if let Some(i) = info {
            style::description(ui, i.desc, &mut self.config.whole_descriptions);
        }
        // actions
        let mut action = None;
        let mut into_group = None;
        let parent_ty = sub.split_last().and_then(|(_, p)| self.doc.node(top, p)).and_then(|p| p.get("type")).and_then(Value::as_str).map(str::to_string);
        let in_group = parent_ty.as_deref() == Some("group");
        let groups: Vec<(usize, String)> = self
            .doc
            .objects()
            .iter()
            .enumerate()
            .filter(|(i, o)| *i != top && o.get("type").and_then(Value::as_str) == Some("group"))
            .map(|(i, o)| (i, doc::label(o)))
            .collect();
        ui.horizontal_wrapped(|ui| {
            // (buttons that do not fit go to the next line whole: the last one
            // was squeezed into a column a letter wide)
            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
            if !sub.is_empty() && ui.button("↑ Parent").on_hover_text("Select the node this one belongs to.").clicked() {
                action = Some("parent");
            }
            if ui.button("Duplicate").on_hover_text(format!("Copy it next to the original ({}).", super::actions::keys_text(ui.ctx(), super::actions::get(super::actions::Act::Duplicate)))).clicked() {
                action = Some("dup");
            }
            if ui.button("Delete").on_hover_text(format!("Remove it ({}). A combinator keeps at least one child.", super::actions::keys_text(ui.ctx(), super::actions::get(super::actions::Act::Delete)))).clicked() {
                action = Some("del");
            }
            if ui.button("Frame").on_hover_text(format!("Point the camera at it ({}).", super::actions::keys_text(ui.ctx(), super::actions::get(super::actions::Act::Frame)))).clicked() {
                action = Some("frame");
            }
            if sub.is_empty() && ty != "emitter" {
                style::room(ui, "Into group");
                ui.add_enabled_ui(!groups.is_empty(), |ui| {
                    ui.menu_button("Into group", |ui| {
                        for (g, label) in &groups {
                            if ui.button(label).clicked() {
                                into_group = Some(*g);
                                ui.close();
                            }
                        }
                    })
                    .response
                    .on_hover_text("Move it into a group (it stays where it is; the group then moves it with the rest).")
                    .on_disabled_hover_text("There is no group to put it in yet: add one (Combine > group), or Wrap in > group.");
                });
            }
            if in_group && ui.button("Out of group").on_hover_text("Make it an object of its own again, where it is (with the material it had from the group).").clicked() {
                action = Some("ungroup");
            }
            if ui.button("Modifiers…").on_hover_text(format!("Twist, bend, ripples, bumps, bricks...: pick one from the library to apply it ({}).", super::actions::keys_text(ui.ctx(), super::actions::get(super::actions::Act::Modifiers)))).clicked() {
                self.show_modifiers = true;
            }
            let emitter = ty == "emitter" && sub.is_empty();
            style::room(ui, "Wrap in");
            ui.add_enabled_ui(!emitter, |ui| {
            ui.menu_button("Wrap in", |ui| {
                // (a group holds whole objects: only those can go into one)
                let whole = (sub.is_empty() || in_group).then_some("group");
                for w in ["union", "intersection", "difference", "repeat", "mirror", "twist", "bend", "round", "shell", "displace", "relief", "slice"].into_iter().chain(whole) {
                    let desc = schema::shape(w).map(|s| s.desc).unwrap_or("");
                    if ui.button(w).on_hover_text(desc).clicked() {
                        if let Some(s) = self.doc.wrap(top, &sub, w) {
                            self.sel = s;
                        }
                        ui.close();
                    }
                }
            })
            .response
            .on_hover_text("Put this node inside a combinator or modifier (it becomes the first child).")
            .on_disabled_hover_text("An emitter stays a top-level object: it cannot go inside another.");
            });
            if has_children {
                ui.menu_button("Add child", |ui| {
                    // a group takes whole objects of any kind
                    let group = ty == "group";
                    let cats: &[&str] = if group { &["Primitives", "Surfaces", "Fractals", "Blobs", "Combine", "Modify", "Landscape"] } else { &["Primitives", "Fractals", "Blobs", "Combine", "Modify"] };
                    for &cat in cats {
                        ui.menu_button(cat, |ui| {
                            let fams = if cat == "Fractals" { &crate::formulas::CATEGORIES[..] } else { &[] };
                            for s in schema::shapes().iter().filter(|s| (s.category == cat || fams.contains(&s.category)) && (group || (s.ty != "group" && s.ty != "flame"))) {
                                if ui.button(s.ty).on_hover_text(s.desc).clicked() {
                                    if let Ok(v) = serde_json::from_str(s.new)
                                        && let Some(sel) = self.doc.add_child(top, &sub, v)
                                    {
                                        self.sel = sel;
                                    }
                                    ui.close();
                                }
                            }
                        });
                    }
                })
                .response
                .on_hover_text("Add a shape to this combinator.");
            }
        });
        match action {
            Some("parent") => {
                self.sel = Selection::Node { top, sub: sub[..sub.len() - 1].to_vec() };
                return;
            }
            Some("dup") => {
                self.duplicate();
                return;
            }
            Some("del") => {
                self.delete();
                return;
            }
            Some("frame") => self.frame_selected(),
            Some("ungroup") => {
                if let Some(s) = self.doc.out_of_group(top, &sub) {
                    self.sel = s;
                    self.placed.0.clear();
                    self.lost_bodies();
                }
                return;
            }
            _ => {}
        }
        if let Some(g) = into_group {
            if let Some(s) = self.doc.into_group(top, g) {
                self.sel = s;
                self.placed.0.clear();
                self.lost_bodies();
            }
            return;
        }
        if self.doc.node(top, &sub).is_none() {
            return;
        }

        // what it costs (a group: all its members)
        if let Some((first, end)) = self.selected_in(self.seen()) {
            let o = &self.seen().objects[first as usize];
            let total = self.cycles_in_all();
            let (cycles, evals) = (first..end).filter_map(|i| self.costs.get(i as usize)).fold((0, 0), |(c, e), k| (c + k.cycles, e + k.evals));
            let tpu = crate::render::ticks_per_us();
            // (one line, whatever the numbers: at two or three by turns, as
            // they changed, all the inspector below them moved)
            let line = format!("CPU cost: {:.1}% of the last frame", cycles as f64 / total * 100.0);
            let mut text = format!("{:.2} ms over all cores, {evals} evaluations of 8 points.", cycles as f64 / tpu / 1000.0);
            // (within one object: a group member's path goes on inside it)
            if end == first + 1
                && let Some(id) = sub.get(o.path.len()..).and_then(|rest| o.node_id(rest))
            {
                let all = o.node_cycles.first().copied().unwrap_or(0.0);
                let mine = o.node_cycles.get(id).copied().unwrap_or(0.0);
                if all > 0.0 {
                    text += &format!(" One evaluation ≈ {all:.0} cycles; this node ≈ {mine:.0} ({:.0}%).", mine / all * 100.0);
                }
            }
            style::note(ui, line).on_hover_text(
                text + "\n\nMeasured while rendering: CPU cycles spent intersecting, shadowing, occluding and shading this object, summed over all threads. \
                 The per-node figure is an estimate from timing each operation of the object's distance program.",
            );
        }

        let mut changed = false;
        style::section(ui, ("shape", top, sub.clone()), "Shape", true, |ui| {
        style::props(ui, ("node", top, sub.clone()), |ui| {
            // name and placement
            let mut name = n.get("name").and_then(Value::as_str).unwrap_or("").to_string();
            ui.label("name").on_hover_text(schema::field_desc(&ty, "name"));
            if ui.add(egui::TextEdit::singleline(&mut name).desired_width(f32::INFINITY)).on_hover_text(schema::field_desc(&ty, "name")).changed() {
                if name.is_empty() {
                    n.as_object_mut().map(|o| o.remove("name"));
                } else {
                    n["name"] = json!(name);
                }
                changed = true;
            }
            ui.end_row();
            for (key, default) in [("position", json!([0.0, 0.0, 0.0])), ("rotation", json!([0.0, 0.0, 0.0])), ("scale", json!(1.0))] {
                let mut v = n.get(key).cloned().filter(|v| !v.is_null()).unwrap_or(default);
                ui.label(style::pretty(key)).on_hover_text(schema::field_desc(&ty, key));
                if edit_value(ui, &ty, key, &mut v) {
                    n[key] = v;
                    changed = true;
                }
                ui.end_row();
            }
            // the shape's own parameters, every one (defaults filled in: kept
            // while the node is the same, as the filling parses it)
            let cache = match self.defaults_cache.take() {
                Some(c) if c.top == top && c.sub == sub && same_but_pose(&c.node, &n) => c,
                _ => DefaultsCache { top, sub: sub.clone(), node: n.clone(), full: schema::with_defaults(&n).unwrap_or(n.clone()) },
            };
            if let Some(obj) = cache.full.as_object() {
                for (k, dv) in obj {
                    if OWN_SECTION.contains(&k.as_str()) {
                        continue;
                    }
                    let mut v = n.get(k).cloned().unwrap_or(dv.clone());
                    ui.label(style::pretty(k)).on_hover_text(schema::field_desc(&ty, k));
                    if edit_value(ui, &ty, k, &mut v) {
                        if v.is_null() {
                            n.as_object_mut().map(|o| o.remove(k));
                        } else {
                            n[k.as_str()] = v;
                        }
                        changed = true;
                    }
                    ui.end_row();
                }
            }
            self.defaults_cache = Some(cache);
        });
        });

        // top level: physics and render options
        if sub.is_empty() {
            style::section(ui, ("phys", top), "Physics and rendering", false, |ui| {
            style::props(ui, ("top", top), |ui| {
                let mut friction = n.get("friction").and_then(Value::as_f64).unwrap_or(0.5) as f32;
                if style::slider(ui, "friction", schema::field_desc(&ty, "friction"), &mut friction, 0.0..=2.0, false) {
                    n["friction"] = json!(round(friction as f64));
                    changed = true;
                }
                let mut bounce = n.get("bounce").and_then(Value::as_f64).unwrap_or(0.15) as f32;
                if style::slider(ui, "bounce", schema::field_desc(&ty, "bounce"), &mut bounce, 0.0..=1.0, false) {
                    n["bounce"] = json!(round(bounce as f64));
                    changed = true;
                }
                // mass: automatic (from the size) or set (moving does not
                // change it: worked out again only for a new shape or
                // material; from the document's node, which it is worked out
                // from, not this frame's edit of it)
                // (compared in place, copied only when it is another)
                let doc_node = self.doc.node(top, &[]);
                let materials = self.doc.v.get("materials");
                let fresh = self.natural_mass.as_ref().is_some_and(|c| c.top == top && c.materials.as_ref() == materials && doc_node.is_some_and(|d| same_but_pose(&c.node, d)));
                if !fresh {
                    let (mass, dense) = super::physics::natural_mass(&self.doc.v, top).unwrap_or((1.0, false));
                    self.natural_mass = Some(MassCache { top, node: doc_node.cloned().unwrap_or_default(), materials: materials.cloned(), mass, dense });
                }
                let (auto, dense) = self.natural_mass.as_ref().map_or((1.0, false), |c| (c.mass, c.dense));
                let whence = if dense { "its material's density times its volume" } else { "its size" };
                ui.label("mass").on_hover_text(schema::field_desc(&ty, "mass"));
                ui.horizontal(|ui| match n.get("mass").and_then(Value::as_f64) {
                    Some(m) => {
                        let speed = m * 0.01;
                        let mut m = m;
                        let r = ui
                            .add(egui::DragValue::new(&mut m).speed(speed).range(0.01..=1e6).suffix(" kg").max_decimals(2))
                            .on_hover_text(schema::field_desc(&ty, "mass"));
                        if r.changed() {
                            n["mass"] = json!(round(m));
                            changed = true;
                        }
                        if ui.small_button("auto").on_hover_text("Go back to the mass from its size.").clicked() {
                            n.as_object_mut().map(|o| o.remove("mass"));
                            changed = true;
                        }
                    }
                    None => {
                        ui.label(format!("auto (≈{auto:.1} kg)")).on_hover_text(format!("{} Now: from {whence}.", schema::field_desc(&ty, "mass")));
                        if ui.small_button("set").on_hover_text("Give it a mass of its own.").clicked() {
                            n["mass"] = json!(round(auto as f64));
                            changed = true;
                        }
                    }
                });
                ui.end_row();
                for (key, default) in [("locked", false), ("gravity", true), ("shadow", true)] {
                    let mut b = n.get(key).and_then(Value::as_bool).unwrap_or(default);
                    // ("gravity" is whether it falls; how hard is the World's)
                    let label = if key == "gravity" { "falls" } else { key };
                    if style::check(ui, label, schema::field_desc(&ty, key), &mut b) {
                        n[key] = json!(b);
                        changed = true;
                    }
                }
                for key in ["step", "bound"] {
                    let mut v = n.get(key).cloned().unwrap_or(Value::Null);
                    ui.label(key).on_hover_text(schema::field_desc(&ty, key));
                    let c = match &mut v {
                        Value::Null => {
                            let mut c = false;
                            ui.horizontal(|ui| {
                                ui.label("auto").on_hover_text(schema::field_desc(&ty, key));
                                if ui.small_button("set").on_hover_text("Override the automatic value.").clicked() {
                                    v = json!(if key == "step" { 0.8 } else { 2.0 });
                                    c = true;
                                }
                            });
                            c
                        }
                        _ => {
                            let mut x = v.as_f64().unwrap_or(1.0);
                            let mut clear = false;
                            let c = ui
                                .horizontal(|ui| {
                                    let c = float_drag(ui, &mut x, key, schema::field_desc(&ty, key));
                                    clear = ui.small_button("auto").on_hover_text("Go back to the automatic value.").clicked();
                                    c
                                })
                                .inner;
                            v = if clear { Value::Null } else { json!(x) };
                            c || clear
                        }
                    };
                    if c {
                        if v.is_null() {
                            n.as_object_mut().map(|o| o.remove(key));
                        } else {
                            n[key] = v;
                        }
                        changed = true;
                    }
                    ui.end_row();
                }
            });
            });
        }
        // what an emitter sends out: how its copies move (they are bodies of their own)
        let emitted = sub.len() == 1 && self.doc.node(top, &[]).and_then(|t| t.get("type")).and_then(Value::as_str) == Some("emitter");
        if emitted {
            style::section(ui, ("emit phys", top), "Physics of the copies", false, |ui| {
                style::props(ui, ("emit phys props", top), |ui| {
                    for (key, default, range) in [("friction", 0.5, 0.0..=2.0), ("bounce", 0.15, 0.0..=1.0)] {
                        let mut v = n.get(key).and_then(Value::as_f64).unwrap_or(default) as f32;
                        if style::slider(ui, key, schema::field_desc(&ty, key), &mut v, range, false) {
                            n[key] = json!(round(v as f64));
                            changed = true;
                        }
                    }
                    ui.label("mass").on_hover_text(schema::field_desc(&ty, "mass"));
                    ui.horizontal(|ui| match n.get("mass").and_then(Value::as_f64) {
                        Some(mut m) => {
                            let speed = m * 0.01;
                            if ui.add(egui::DragValue::new(&mut m).speed(speed).range(0.01..=1e6).suffix(" kg").max_decimals(2)).changed() {
                                n["mass"] = json!(round(m));
                                changed = true;
                            }
                            if ui.small_button("auto").on_hover_text("Go back to the mass from its material and size.").clicked() {
                                n.as_object_mut().map(|o| o.remove("mass"));
                                changed = true;
                            }
                        }
                        None => {
                            ui.label("auto").on_hover_text("From its material's density and its volume, else its size.");
                            if ui.small_button("set").on_hover_text("Give the copies a mass of their own.").clicked() {
                                n["mass"] = json!(1.0);
                                changed = true;
                            }
                        }
                    });
                    ui.end_row();
                    for (key, default) in [("gravity", true), ("shadow", true)] {
                        let mut b = n.get(key).and_then(Value::as_bool).unwrap_or(default);
                        let label = if key == "gravity" { "falls" } else { key };
                        if style::check(ui, label, schema::field_desc(&ty, key), &mut b) {
                            n[key] = json!(b);
                            changed = true;
                        }
                    }
                });
            });
        }
        if changed {
            if let Some(m) = fit_knots(&mut n) {
                self.say(m);
            }
            // a physics setting changed: the object moves again at once, to show it
            let old = self.doc.node(top, &sub);
            if sub.is_empty() && ["friction", "bounce", "mass", "locked", "gravity"].iter().any(|k| old.and_then(|o| o.get(*k)) != n.get(*k)) {
                self.wake = Some(top);
            }
            self.doc.checkpoint(false);
            if let Some(slot) = self.doc.node_mut(top, &sub) {
                put_back(slot, n);
            }
            self.doc.touch();
        }
        // another material may be another density: the object then moves
        // again at once. Its density is looked up only when the document
        // has changed since it last was: for a group with no density given
        // it is a walk through every member (bonsai's leaves: 0.9 ms, and
        // it was done twice in every frame of the window)
        let density = |d: &doc::Doc| d.node(top, &[]).and_then(|t| super::physics::density_of(&d.v, t));
        let before = match self.density_seen {
            Some((version, of, d)) if version == self.doc.version && of == top => d,
            _ => density(&self.doc),
        };
        let version = self.doc.version;
        style::section(ui, ("material", top, sub.clone()), "Material", true, |ui| self.material_section(ui, top, &sub));
        let after = if self.doc.version == version { before } else { density(&self.doc) };
        self.density_seen = Some((self.doc.version, top, after));
        if after != before {
            self.wake = Some(top);
        }
    }

    fn material_section(&mut self, ui: &mut egui::Ui, top: usize, sub: &[usize]) {
        let Some(current) = self.doc.node(top, sub).map(|n| n.get("material").cloned()) else { return };
        let mut assign: Option<Value> = None;
        let mut remove = false;
        // the material as it renders, on a sphere, and what it is
        let def = match &current {
            Some(Value::Object(_)) => current.clone(),
            Some(Value::String(name)) => self.doc.v.get("materials").and_then(|m| m.get(name.as_str())).cloned(),
            _ => None,
        }
        .unwrap_or_else(|| serde_json::to_value(MaterialDef::default()).unwrap_or_default());
        let kind = match &current {
            Some(Value::Object(_)) => "Its own material (only this object)".to_string(),
            Some(Value::String(name)) => {
                // (counted again only when the document has changed: it is a
                // walk through every node of the scene; bonsai's: 1.2 ms of
                // every frame with any of its glass selected)
                let users = match &self.users_seen {
                    Some((version, of, n)) if *version == self.doc.version && of == name => *n,
                    _ => {
                        let n: usize = self.doc.objects().iter().map(|o| uses(o, name)).sum();
                        self.users_seen = Some((self.doc.version, name.clone(), n));
                        n
                    }
                };
                format!("Scene material '{name}', shared by {users} object(s): editing it changes all of them")
            }
            _ => "No material of its own: it uses its parent's, or plain grey".to_string(),
        };
        ui.horizontal(|ui| {
            let key = super::library::preview_key(&def);
            let look = super::library::look(&def);
            let size = egui::vec2(72.0, 72.0);
            match self.previews.live(&key, || super::previews::material_scene(&look)) {
                Some(t) => {
                    ui.add(egui::Image::new(t).fit_to_exact_size(size).corner_radius(egui::CornerRadius::same(6)));
                }
                None => {
                    ui.allocate_exact_size(size, egui::Sense::hover());
                }
            }
            ui.vertical(|ui| {
                style::note(ui, kind.clone());
                ui.horizontal_wrapped(|ui| {
                    let a = super::actions::get(super::actions::Act::Library);
                    if ui.button("Library…").on_hover_text(format!("{} ({})", a.tip, super::actions::keys_text(ui.ctx(), a))).clicked() {
                        self.show_library = true;
                    }
                    if ui.button("Random").on_hover_text("Generate a new random procedural material for it.").clicked() {
                        self.rng = self.rng.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                        assign = serde_json::to_value(materials::random(self.rng)).ok();
                    }
                    if current.is_some() && ui.button("Use parent's").on_hover_text("No material of its own: it uses its parent's, or plain grey.").clicked() {
                        remove = true;
                    }
                });
            });
        });
        if remove || assign.is_some() {
            self.doc.checkpoint(true);
            if let Some(n) = self.doc.node_mut(top, sub).and_then(Value::as_object_mut) {
                match assign {
                    Some(v) => {
                        n.insert("material".into(), v);
                    }
                    None => {
                        n.remove("material");
                    }
                }
            }
            self.doc.touch();
            return;
        }
        match current {
            Some(Value::Object(m)) => {
                let mut def: MaterialDef = match serde_json::from_value(Value::Object(m.clone())) {
                    Ok(d) => d,
                    Err(e) => {
                        ui.colored_label(style::ERROR, e.to_string());
                        return;
                    }
                };
                if materials::editor(ui, &mut def, &mut self.previews)
                    && let Ok(v) = serde_json::to_value(&def)
                {
                    self.doc.checkpoint(false);
                    if let Some(n) = self.doc.node_mut(top, sub) {
                        n["material"] = v;
                    }
                    self.doc.touch();
                }
                ui.horizontal(|ui| {
                    ui.add(egui::TextEdit::singleline(&mut self.lib_name).hint_text("name").desired_width(120.0))
                        .on_hover_text("A name for saving this material.");
                    let named = !self.lib_name.trim().is_empty();
                    if ui.add_enabled(named, egui::Button::new("Save to library")).on_hover_text("Add it to library/materials.json for every scene.").clicked() {
                        // (a material of that name already there stays)
                        let want = self.lib_name.trim().to_string();
                        let name = self.library.free_name(&want);
                        let r = self.library.store(&name, Value::Object(m.clone()));
                        self.say(match r {
                            Ok(()) if name != want => format!("saved as '{name}' (the library already has a '{want}')"),
                            Ok(()) => format!("saved '{name}' to the library"),
                            Err(e) => e,
                        });
                    }
                    if ui
                        .add_enabled(named, egui::Button::new("Share in scene"))
                        .on_hover_text("Make it a named scene material that other objects can share.")
                        .clicked()
                    {
                        // (not over a scene material of that name: other objects use it)
                        let want = self.lib_name.trim().to_string();
                        let mats = self.doc.v.get("materials").cloned().unwrap_or_default();
                        let name = super::materials::free_name(&want, |n| mats.get(n).is_some());
                        if name != want {
                            self.say(format!("shared as '{name}' (the scene already has a '{want}')"));
                        }
                        self.doc.checkpoint(true);
                        self.doc.object_mut("materials").insert(name.clone(), Value::Object(m.clone()));
                        if let Some(n) = self.doc.node_mut(top, sub) {
                            n["material"] = json!(name);
                        }
                        self.doc.touch();
                    }
                });
            }
            Some(Value::String(name)) => {
                if ui.button("Make unique").on_hover_text("Copy it into this node so it can change on its own.").clicked() {
                    if let Some(v) = self.doc.v.get("materials").and_then(|m| m.get(&name)).cloned() {
                        self.doc.checkpoint(true);
                        if let Some(n) = self.doc.node_mut(top, sub) {
                            n["material"] = v;
                        }
                        self.doc.touch();
                    }
                    return;
                }
                let Some(v) = self.doc.v.get("materials").and_then(|m| m.get(&name)).cloned() else {
                    ui.colored_label(style::ERROR, "not defined in the scene's materials");
                    return;
                };
                if let Ok(mut def) = serde_json::from_value::<MaterialDef>(v)
                    && materials::editor(ui, &mut def, &mut self.previews)
                    && let Ok(v) = serde_json::to_value(&def)
                {
                    self.doc.checkpoint(false);
                    self.doc.object_mut("materials").insert(name.clone(), v);
                    self.doc.touch();
                }
            }
            _ => {
                style::note(ui, "Give it a material from the library (or a random one) to edit it.");
            }
        }
    }

    pub(super) fn env_inspector(&mut self, ui: &mut egui::Ui) {
        let env = self.scene.env;
        let e = self.doc.v.get("environment").cloned().unwrap_or(json!({}));
        // one edit of the environment: `force` makes it an undo step of its own
        // (a choice or a switch), else it joins a drag's step
        let set = |doc: &mut doc::Doc, key: &str, v: Option<Value>, force: bool| {
            doc.checkpoint(force);
            let o = doc.object_mut("environment");
            match v {
                Some(v) => {
                    o.insert(key.into(), v);
                }
                None => {
                    o.remove(key);
                }
            }
            doc.touch();
        };
        style::section(ui, "env sun", "Sun and sky", true, |ui| {
            style::props(ui, "env sun", |ui| {
                let preset = e.get("preset").and_then(Value::as_str).unwrap_or("golden").to_string();
                let tip = "fraktal256's palettes: sun, sky, fog and water colours. The settings below override parts of it.";
                style::row(ui, "preset", tip, |ui| {
                    egui::ComboBox::from_id_salt("env preset")
                        .selected_text(&preset)
                        .show_ui(ui, |ui| {
                            for p in ["golden", "dusk", "frozen", "storm"] {
                                if ui.selectable_label(preset == p, p).clicked() && preset != p {
                                    set(&mut self.doc, "preset", Some(json!(p)), true);
                                }
                            }
                        })
                        .response
                        .on_hover_text(tip);
                });
                let sky = e.get("sky").and_then(Value::as_str).unwrap_or("day").to_string();
                let skies = [
                    ("day", "day", "The daytime sky: gradient, clouds, the sun's disk. It lights the scene through the ambient level, reflections and the fog."),
                    ("stars", "stars", "A night sky of stars, very dim: with the sun and ambient levels at 0, glowing objects are nearly the only light."),
                    ("off", "off", "No sky: black. With the sun and ambient levels at 0 too, only glowing objects light the scene, and without any the image is black."),
                ];
                if let Some(v) = style::choice(ui, "sky", "What is seen beyond everything, and the light it gives (reflections, fog, the water's colour).", sky.as_str(), &skies) {
                    set(&mut self.doc, "sky", Some(json!(v)), true);
                }
                // the time of day: the sun and the moon move, with dawn, dusk and night
                let tod = e.get("time_of_day").and_then(Value::as_f64);
                let tip = "Place the sun and the moon by the hour: the sun rises at 6 in the east, is highest at 12 (where the sun azimuth and elevation point) and sets at 18 in the west; the full moon is opposite and lights the night. Sunrise and sunset redden the light and the sky; the stars come out after dusk. Unticked: the sun stays where azimuth and elevation put it.";
                style::row(ui, "time of day", tip, |ui| {
                    ui.horizontal(|ui| {
                        let mut on = tod.is_some();
                        if ui.checkbox(&mut on, "").on_hover_text(tip).changed() {
                            set(&mut self.doc, "time_of_day", on.then(|| json!(17.5)), true);
                        }
                        let mut h = tod.unwrap_or(12.0) as f32;
                        let clock = |v: f64, _: RangeInclusive<usize>| {
                            let m = (v * 60.0).round() as i64;
                            format!("{:02}:{:02}", m / 60 % 24, m % 60)
                        };
                        style::rest(ui);
                        if ui.add_enabled(on, egui::Slider::new(&mut h, 0.0..=24.0).custom_formatter(clock)).on_hover_text(tip).changed() {
                            set(&mut self.doc, "time_of_day", Some(json!((h as f64 * 100.0).round() / 100.0)), false);
                        }
                    });
                });
                // what the file says, not where the hour has put the sun (or the moon)
                let base = crate::scene::env_base(&e);
                let (az, mut el) = base.as_ref().map_or_else(|| sun_angles(env.sun_dir), |b| b.sun);
                // (the file may say 215: the slider shows it as -145)
                let mut az = (az + 180.0).rem_euclid(360.0) - 180.0;
                let a = style::slider(ui, "sun azimuth", "Compass direction of the sun, degrees from -z toward +x (with a time of day: where it stands at noon).", &mut az, -180.0..=180.0, false);
                let b = style::slider(ui, "sun elevation", "Height of the sun above the horizon, degrees. Low suns give long shadows (with a time of day: its height at noon).", &mut el, -10.0..=90.0, false);
                if a || b {
                    self.doc.checkpoint(false);
                    set_sun(self.doc.object_mut("environment"), az as f64, el as f64, b);
                    self.doc.touch();
                }
                for (key, name, tip) in [
                    ("sun_level", "sun level", "Brightness of direct sunlight, as a multiple of the scene's sun (0 = no sun: night, lit by glowing objects)."),
                    ("ambient_level", "ambient level", "Brightness of the sky's fill light in shadows and on surfaces facing away from the sun, as a multiple (0 = black shadows)."),
                ] {
                    let mut v = e.get(key).and_then(Value::as_f64).unwrap_or(1.0) as f32;
                    if style::slider(ui, name, tip, &mut v, 0.0..=4.0, false) {
                        set(&mut self.doc, key, Some(json!((v * 1000.0).round() / 1000.0)), false);
                    }
                }
                // (the file's: the rain adds its own)
                let mut fog = base.as_ref().map_or(env.fog, |b| b.fog);
                if style::slider(ui, "fog density", "How quickly distant things fade into the haze (per metre). 0 = clear air.", &mut fog, 0.0..=0.05, true) {
                    set(&mut self.doc, "fog_density", Some(json!(round(fog as f64))), false);
                }
                let mut clouds = base.as_ref().map_or(env.clouds, |b| b.clouds);
                if style::slider(ui, "cloud cover", "The sky's noise clouds: 0 = clear sky, 1 = overcast (cloud objects are separate).", &mut clouds, 0.0..=1.0, false) {
                    set(&mut self.doc, "clouds", Some(json!(round(clouds as f64))), false);
                }
            });
        });
        style::section(ui, "env weather", "Weather", true, |ui| {
            style::props(ui, "env weather", |ui| {
                let mut rain = env.rain;
                let tip = "How hard it rains: 0 = not at all, 0.2 a shower, 1 a downpour. Drops fall (not under a roof), puddles and open water ring with them, clouds close over, the sky greys and far things fade; and it is heard. It falls while the view or anything in it moves; once all stands still it hangs in the air as in a photograph, and the picture settles (Render > animate water lets it fall on and on).";
                if style::slider(ui, "rain", tip, &mut rain, 0.0..=1.0, false) {
                    set(&mut self.doc, "rain", (rain > 0.0).then(|| json!(round(rain as f64))), false);
                }
                let own = e.get("wetness").is_some();
                let tip = "How wet the ground is: what faces up under the open sky darkens and shines, and from about a half on there are puddles. Under roofs and trees it stays dry. Unticked: as wet as the rain makes it (dry without rain); ticked, wet after the rain, or dry in it.";
                style::row(ui, "wetness", tip, |ui| {
                    ui.horizontal(|ui| {
                        let mut on = own;
                        if ui.checkbox(&mut on, "").on_hover_text(tip).changed() {
                            set(&mut self.doc, "wetness", on.then(|| json!(if env.wet > 0.0 { round(env.wet as f64) } else { 0.8 })), true);
                        }
                        let mut wet = env.wet;
                        style::rest(ui);
                        if ui.add_enabled(on, egui::Slider::new(&mut wet, 0.0..=1.0)).on_hover_text(tip).changed() {
                            set(&mut self.doc, "wetness", Some(json!(round(wet as f64))), false);
                        }
                    });
                });
            });
        });
        style::section(ui, "env haze", "Haze", true, |ui| {
            style::props(ui, "env haze", |ui| {
                let mut haze = env.haze;
                let tip = "Air the light shows in (per metre: by 1, half the light is left after a metre): lit only where the sun, the sky and lamps reach, so shadows fall through it and light comes through gaps in shafts. 0 = none. Thick haze suits small things (a walker centimetres tall wants tens); the render settings' haze strength, detail and contrast act on it.";
                if style::slider(ui, "haze density", tip, &mut haze, 0.0..=100.0, true) {
                    set(&mut self.doc, "haze_density", (haze > 0.0).then(|| json!(round(haze as f64))), false);
                }
                let top = e.get("haze_top").and_then(Value::as_f64);
                let tip = "The height (metres) the haze reaches up to: below it the air is hazy, above it clear, so the sky shows through gaps above. Unticked: everywhere.";
                style::row(ui, "haze top", tip, |ui| {
                    ui.horizontal(|ui| {
                        let mut on = top.is_some();
                        if ui.checkbox(&mut on, "").on_hover_text(tip).changed() {
                            let at = (self.cam.exact()[1] + 1.0).max(0.0);
                            set(&mut self.doc, "haze_top", on.then(|| json!(round(at))), true);
                        }
                        let mut y = top.unwrap_or(10.0);
                        if ui.add_enabled(on, egui::DragValue::new(&mut y).speed(0.01).suffix(" m")).on_hover_text(tip).changed() {
                            set(&mut self.doc, "haze_top", Some(json!(round(y))), false);
                        }
                    });
                });
            });
        });
        style::section(ui, "env world", "World", true, |ui| {
            style::props(ui, "env world", |ui| {
                let tip = "How hard things fall, m/s²: dropped objects, emitted copies, floating in water, and game mode's walker (its jump and rocket are a person's on Earth, so they carry further where gravity is weaker). Earth 9.81, Mars 3.71, the Moon 1.62; 0: nothing falls.";
                let mut g = self.scene.gravity;
                if style::slider(ui, "gravity (m/s²)", tip, &mut g, 0.0..=30.0, false) {
                    set(&mut self.doc, "gravity", Some(json!(round(g as f64))), false);
                }
                style::row(ui, "", tip, |ui| {
                    ui.horizontal(|ui| {
                        for (name, v) in [("Earth", 9.81), ("Mars", 3.71), ("Moon", 1.62), ("None", 0.0)] {
                            ui.visuals_mut().selection.bg_fill = style::HELD;
                            if ui.selectable_label((self.scene.gravity - v as f32).abs() < 1e-3, name).clicked() {
                                set(&mut self.doc, "gravity", Some(json!(v)), true);
                            }
                        }
                    });
                });
            });
        });
        style::section(ui, "env colours", "Colours", true, |ui| {
            style::props(ui, "env colours", |ui| {
                // the file's colours (the time of day and the sky dim and tint what is seen)
                let base = crate::scene::env_base(&e).map_or([env.sky_zen, env.sky_hor, env.fog_col, env.amb_col], |b| b.colours);
                for (key, name, tip, col) in [
                    ("sky_zenith", "sky overhead", "Sky colour straight up (at noon, with a time of day).", base[0]),
                    ("sky_horizon", "sky at horizon", "Sky colour at the horizon (at noon, with a time of day).", base[1]),
                    ("fog_color", "fog", "Colour of the distance fog (by day: the night and a starry or no sky darken it).", base[2]),
                    ("ambient", "ambient light", "Colour of the sky light filling shadows (direct mode; at noon, with a time of day).", base[3]),
                    ("haze_color", "haze", "The share of each colour the haze scatters: white is the light's own colour; warm for dust, blue for mist.", env.haze_col),
                ] {
                    let mut c = col.to_array();
                    if style::colour(ui, name, tip, &mut c) {
                        set(&mut self.doc, key, Some(json!(c.map(|v| round(v as f64)))), false);
                    }
                }
            });
        });
        // the water object's waves (also in its own inspector)
        if let Some(i) = self.doc.objects().iter().position(|o| o.get("type").and_then(Value::as_str) == Some("water")) {
            let node = self.doc.objects()[i].clone();
            style::section(ui, "env water", "Water", true, |ui| {
                style::props(ui, "env water", |ui| {
                    for (key, name, tip) in [
                        ("waves", "wave height", "Size of the water's waves, as a multiple (0 = flat as a mirror). Floating objects ride them; bigger waves also draw stronger caustics on the bed."),
                        ("wave_speed", "wave speed", "How fast the waves move while the water is animated (Render > Lighting > animate water), as a multiple."),
                    ] {
                        let mut v = node.get(key).and_then(Value::as_f64).unwrap_or(1.0) as f32;
                        if style::slider(ui, name, tip, &mut v, 0.0..=4.0, false) {
                            self.doc.checkpoint(false);
                            if let Some(n) = self.doc.node_mut(i, &[]) {
                                n[key] = json!((v * 100.0).round() / 100.0);
                            }
                            self.doc.touch();
                        }
                    }
                });
            });
        }
        let _ = sun_from_angles;
    }
}

/// The sun where its two sliders have it, of which one was moved: the
/// elevation's if `height`. The other angle is written down only where the
/// scene has neither, the sun standing by its direction or the preset; and
/// after the one moved, by which the undo step is called.
fn set_sun(env: &mut serde_json::Map<String, Value>, az: f64, el: f64, height: bool) {
    let mut angles = [("sun_azimuth", az), ("sun_elevation", el)];
    if height {
        angles.reverse();
    }
    let neither = angles.iter().all(|(k, _)| env.get(*k).is_none_or(Value::is_null));
    env.remove("sun_direction");
    for (key, v) in &angles[..if neither { 2 } else { 1 }] {
        env.insert(key.to_string(), json!(round(*v)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_part_says_what_it_is_in() {
        let car = json!({ "type": "union", "name": "car" });
        assert_eq!(kind("box", "box", None), "");
        assert_eq!(kind("box", "ramp", None), "box");
        assert_eq!(kind("box", "box", Some(&car)), "in car");
        assert_eq!(kind("cylinder", "wheel", Some(&json!({ "type": "group" }))), "cylinder in group");
    }

    /// The inspector edits a node's own fields without copying what it
    /// holds, and writes back the node a whole copy edited the same way
    /// would be: the same fields in the same order, its members as they
    /// were.
    #[test]
    fn a_node_is_edited_without_copying_what_it_holds() {
        let nodes = [
            json!({ "type": "group", "name": "pair", "position": [1, 2, 3], "children": [{ "type": "box" }, { "type": "torus", "position": [2, 0, 0] }], "locked": true }),
            json!({ "type": "twist", "child": { "type": "union", "children": [{ "type": "sphere" }, { "type": "box" }] }, "rate": 0.5 }),
            json!({ "children": [{ "type": "sphere" }], "type": "difference", "smooth": 0.1 }),
            json!({ "type": "sphere", "radius": 2.0 }),
            // (not as they should be: left as they are)
            json!({ "type": "union", "children": "none", "child": 3 }),
        ];
        type Edit = fn(&mut Value);
        let edits: [(&str, Edit); 5] = [
            ("nothing", |_| {}),
            ("a field set", |n| n["position"] = json!([4, 5, 6])),
            ("a field more", |n| n["scale"] = json!(2.0)),
            ("a field taken out", |n| {
                n.as_object_mut().map(|o| o.remove("type"));
            }),
            ("several", |n| {
                n.as_object_mut().map(|o| o.remove("name"));
                n["friction"] = json!(0.3);
                n["rate"] = json!(1.5);
            }),
        ];
        for node in &nodes {
            let own = own_fields(node);
            // every field in its place; what it holds made small, and a node
            // that still reads
            assert_eq!(own.as_object().unwrap().keys().collect::<Vec<_>>(), node.as_object().unwrap().keys().collect::<Vec<_>>());
            if node.get("children").is_some_and(Value::is_array) {
                assert_eq!(own["children"], json!([]));
                assert!(own.get("type").is_none() || schema::with_defaults(&own).is_some(), "{own}");
            }
            for (what, edit) in &edits {
                let mut whole = node.clone();
                edit(&mut whole);
                let mut slot = node.clone();
                let mut mine = own_fields(&slot);
                edit(&mut mine);
                put_back(&mut slot, mine);
                // (as text: the fields' order too)
                assert_eq!(slot.to_string(), whole.to_string(), "{what}");
            }
        }
        // the defaults shown are those of the whole node
        let group = &nodes[0];
        let (Some(a), Some(b)) = (schema::with_defaults(&own_fields(group)), schema::with_defaults(group)) else { panic!("a group reads") };
        for (k, v) in b.as_object().unwrap() {
            if !HELD.contains(&k.as_str()) {
                assert_eq!(a.get(k), Some(v), "{k}");
            }
        }
    }

    /// The rows' (top, path, depth).
    fn layout(rows: &[OutlineRow]) -> Vec<(usize, Vec<usize>, usize)> {
        rows.iter().map(|r| (r.top, r.path.clone(), r.depth)).collect()
    }

    /// The object list's filter: the rows that have the text, whatever was
    /// open, each under the rows it belongs to (which are marked as not
    /// having it), and nothing of the objects without it.
    #[test]
    fn the_object_list_filters() {
        let objects = vec![
            json!({ "type": "sphere", "name": "ball" }),
            json!({ "type": "union", "name": "lamp", "children": [
                { "type": "box", "name": "shade" },
                { "type": "twist", "child": { "type": "cylinder", "name": "stem" } }
            ]}),
            json!({ "type": "group", "name": "pair", "children": [{ "type": "box" }, { "type": "sphere", "name": "ball two" }] }),
            json!({ "type": "box", "name": "crate" }),
        ];
        let all = || outline_rows(&objects, &|_, _| true);
        let names = |text: &'static str| -> Vec<(String, bool)> {
            outline_matching(all(), &|r| Some(r.name.contains(text) || r.ty.contains(text))).into_iter().map(|r| (r.name, r.found)).collect()
        };
        let row = |n: &str, found: bool| (n.to_string(), found);
        // a name: the object, and the part of another under its group
        assert_eq!(names("ball"), vec![row("ball", true), row("pair", false), row("ball two", true)]);
        // a part two levels down: under its object; a modifier: under its shape
        assert_eq!(names("stem"), vec![row("lamp", false), row("stem", true)]);
        assert_eq!(names("twist"), vec![row("lamp", false), row("stem", false), row("twist", true)]);
        // a type: every row of it, each under its own
        assert_eq!(names("box"), vec![row("lamp", false), row("shade", true), row("pair", false), row("box", true), row("crate", true)]);
        assert!(names("nothing").is_empty());
        assert_eq!(names("").len(), all().len());
        // all from one that was found to another: those found, not the lamp
        // and the pair, which only show what they are in
        let found = |r: &OutlineRow| Some(r.name == "shade" || r.name == "ball two");
        let (rows, last, to) = (outline_matching(all(), &found), (1, vec![0]), (2, vec![1]));
        assert_eq!(super::super::arrange::between(&to_take(&rows, true), Some(&last), &to), [last.clone(), to.clone()]);
        assert_eq!(super::super::arrange::between(&to_take(&all(), false), Some(&last), &to), [last, (1, vec![1, 0]), (2, vec![])]);
    }

    /// The object list's tree: every object; under an open one its parts
    /// (a boolean's children) and members, a level deeper, and a shape's
    /// modifier under the shape; a closed one's stay hidden. A boolean's or
    /// group's parts can be hidden one by one, a modifier cannot: its shape's
    /// tick hides the two.
    #[test]
    fn the_object_list_is_a_tree() {
        let objects = vec![
            json!({ "type": "sphere", "name": "ball" }),
            json!({ "type": "union", "children": [
                { "type": "box", "disabled": true },
                { "type": "twist", "child": { "type": "sphere" } }
            ]}),
            json!({ "type": "group", "name": "pair", "children": [{ "type": "box" }, { "type": "box" }] }),
        ];
        let open = |top: usize, path: &[usize]| top == 1 && (path.is_empty() || path == [1, 0]);
        let rows = outline_rows(&objects, &open);
        assert_eq!(layout(&rows), vec![(0, vec![], 0), (1, vec![], 0), (1, vec![0], 1), (1, vec![1, 0], 1), (1, vec![1], 2), (2, vec![], 0)]);
        assert_eq!((rows[0].name.as_str(), rows[0].ty.as_str(), rows[0].kids), ("ball", "sphere", false));
        assert_eq!((rows[1].name.as_str(), rows[1].kids, rows[1].open), ("union", true, true));
        assert!(rows[2].hidden && rows[2].can_hide, "a boolean's part: hidden, and can be shown again");
        // the twisted sphere: the sphere, standing for the twist (the union's part)
        assert_eq!((rows[3].name.as_str(), rows[3].whole.clone()), ("sphere", Some(vec![1])));
        assert!(rows[3].kids && rows[3].open && rows[3].can_hide);
        assert_eq!((rows[4].name.as_str(), rows[4].kids), ("twist", false));
        assert!(!rows[4].can_hide && rows[4].whole.is_none(), "a modifier cannot be hidden by itself");
        assert!(rows[5].kids && !rows[5].open, "a closed group keeps its members out of the list");
    }

    /// Two modifiers, twist(bend(box)): the box heads the object (with its
    /// name, from the twist), the bend under it, the twist under that; each
    /// row is its own node. The box's tick is the object's.
    #[test]
    fn modifiers_go_under_what_they_modify() {
        let objects = vec![json!({ "type": "twist", "name": "spiral", "disabled": true, "child": { "type": "bend", "child": { "type": "box" } } })];
        let rows = outline_rows(&objects, &|_, _| true);
        assert_eq!(layout(&rows), vec![(0, vec![0, 0], 0), (0, vec![0], 1), (0, vec![], 2)]);
        assert_eq!((rows[0].name.as_str(), rows[0].ty.as_str()), ("spiral", "box"));
        assert_eq!((rows[1].name.as_str(), rows[2].name.as_str(), rows[2].ty.as_str()), ("bend", "twist", ""));
        assert!(rows[0].can_hide && rows[0].whole == Some(vec![]) && rows.iter().all(|r| r.hidden), "the box stands for the object, hidden");
        assert!(rows[1].kids && !rows[2].kids && rows[1..].iter().all(|r| !r.can_hide && r.whole.is_none()));
        // closed: the box alone; the bend closed: not the twist
        assert_eq!(layout(&outline_rows(&objects, &|_, _| false)), vec![(0, vec![0, 0], 0)]);
        assert_eq!(layout(&outline_rows(&objects, &|_, p: &[usize]| p != [0])).len(), 2);
        // a selection opens the rows above it: the twist's are the box and the bend
        assert_eq!(outline_ancestors(&objects, 0, &[]), vec![vec![0, 0], vec![0]]);
        assert_eq!(outline_ancestors(&objects, 0, &[0]), vec![vec![0, 0]]);
        assert!(outline_ancestors(&objects, 0, &[0, 0]).is_empty());
    }

    /// A modifier over a union: the union heads it, with its parts and then
    /// the modifier under it; and the same in a group, a level down.
    #[test]
    fn a_modified_union_lists_its_parts_then_its_modifier() {
        let shelled = json!({ "type": "shell", "child": { "type": "union", "children": [{ "type": "sphere" }, { "type": "box" }] } });
        let objects = vec![shelled.clone(), json!({ "type": "group", "children": [{ "type": "box" }, shelled] })];
        let rows = outline_rows(&objects, &|_, _| true);
        #[rustfmt::skip]
        assert_eq!(layout(&rows), vec![
            (0, vec![0], 0), (0, vec![0, 0], 1), (0, vec![0, 1], 1), (0, vec![], 1),
            (1, vec![], 0), (1, vec![0], 1), (1, vec![1, 0], 1), (1, vec![1, 0, 0], 2), (1, vec![1, 0, 1], 2), (1, vec![1], 2),
        ]);
        assert_eq!((rows[0].name.as_str(), rows[0].ty.as_str(), rows[3].name.as_str()), ("union", "", "shell"));
        assert!(rows[1].can_hide && rows[2].can_hide && !rows[3].can_hide, "the union's parts can be hidden, the shell not by itself");
        assert!(rows[6].can_hide && rows[6].whole == Some(vec![1]), "the group member's tick: the shell's");
        assert_eq!(outline_ancestors(&objects, 0, &[0, 1]), vec![vec![0]]);
        assert_eq!(outline_ancestors(&objects, 0, &[]), vec![vec![0]]);
        assert_eq!(outline_ancestors(&objects, 1, &[1]), vec![vec![], vec![1, 0]]);
        assert_eq!(outline_ancestors(&objects, 1, &[1, 0, 1]), vec![vec![], vec![1, 0]]);
        assert_eq!(outline_ancestors(&objects, 1, &[0]), vec![Vec::<usize>::new()]);
    }

    /// Every node of every scene shows in the object list once, opened all
    /// the way, and a selection of any opens the rows above it (each of which
    /// is a row too).
    #[test]
    fn every_node_has_one_row() {
        let mut chains = 0;
        for entry in std::fs::read_dir("saves").unwrap().flatten() {
            let Ok(v) = serde_json::from_str::<Value>(&std::fs::read_to_string(entry.path()).unwrap_or_default()) else { continue };
            let Some(objects) = v.get("objects").and_then(Value::as_array) else { continue };
            let rows = outline_rows(objects, &|_, _| true);
            chains += rows.iter().filter(|r| r.whole.is_none()).count();
            let mut doc_paths = Vec::new();
            fn all(n: &Value, top: usize, path: Vec<usize>, out: &mut Vec<(usize, Vec<usize>)>) {
                for (k, c) in doc::children(n).into_iter().enumerate() {
                    all(c, top, [&path[..], &[k]].concat(), out);
                }
                out.push((top, path));
            }
            for (i, o) in objects.iter().enumerate() {
                all(o, i, Vec::new(), &mut doc_paths);
            }
            let mut seen: Vec<(usize, Vec<usize>)> = rows.iter().map(|r| (r.top, r.path.clone())).collect();
            seen.sort();
            doc_paths.sort();
            assert_eq!(seen, doc_paths, "{}", entry.path().display());
            for (k, r) in rows.iter().enumerate() {
                let up = outline_ancestors(objects, r.top, &r.path);
                assert_eq!(up.len(), r.depth, "{}: {:?}", entry.path().display(), r.path);
                // (the nearest is the row above it at one level up)
                if let Some(p) = up.last() {
                    let parent = rows[..k].iter().rev().find(|q| q.depth + 1 == r.depth).unwrap();
                    assert_eq!((parent.top, &parent.path), (r.top, p));
                }
            }
        }
        assert!(chains > 3, "the scenes have modifiers");
    }

    /// The inspector's caches hold while a node only moves.
    #[test]
    fn moving_is_not_a_change_of_shape() {
        let a = json!({ "type": "box", "size": [1, 2, 3], "position": [0, 0, 0], "rotation": [0, 10, 0] });
        let moved = json!({ "type": "box", "size": [1, 2, 3], "position": [5, 1, 0] });
        let resized = json!({ "type": "box", "size": [1, 2, 4], "position": [0, 0, 0] });
        assert!(same_but_pose(&a, &moved));
        assert!(!same_but_pose(&a, &resized));
        assert!(!same_but_pose(&a, &json!({ "type": "box", "size": [1, 2, 3], "material": "gold" })));
    }

    #[test]
    fn knots_that_no_longer_fit_go() {
        // the nurbs scene's torus: 9 points of degree 2, 12 knots; a point removed
        let mut n = json!({"type": "revolve", "degree": 2, "profile": [[0.6, 0], [0.6, 0.2, 0.7], [0.4, 0.2], [0.2, 0.2, 0.7], [0.2, 0], [0.2, -0.2, 0.7], [0.4, -0.2], [0.6, -0.2, 0.7]],
            "knots": [0, 0, 0, 0.25, 0.25, 0.5, 0.5, 0.75, 0.75, 1, 1, 1]});
        assert!(fit_knots(&mut n).is_some());
        assert!(n.get("knots").is_none());
        // fitting knots stay
        let mut n = json!({"type": "revolve", "degree": 2, "profile": [[0, -1], [1, -1, 0.7], [1, 0], [1, 1, 0.7], [0, 1]], "knots": [0, 0, 0, 0.5, 0.5, 1, 1, 1]});
        assert!(fit_knots(&mut n).is_none());
        assert!(n.get("knots").is_some());
        // a net that lost a row
        let mut n = json!({"type": "nurbs", "degree": [3, 3], "points": vec![vec![[0, 0, 0]; 5]; 4], "knots_u": [0, 0, 0, 0, 0.5, 1, 1, 1, 1], "knots_v": [0, 0, 0, 0, 0.5, 1, 1, 1, 1]});
        assert!(fit_knots(&mut n).is_some());
        assert!(n.get("knots_u").is_none() && n.get("knots_v").is_some());
    }

    /// Each of the sun's sliders is a step of its own name, in a new scene
    /// (its angles are whole numbers) as anywhere; and where the scene says
    /// where the sun is some other way, both angles are written down.
    #[test]
    fn a_suns_slider_is_its_own_step() {
        let named = |env: Value, az: f64, el: f64, height: bool| {
            let a = json!({ "environment": env });
            let mut b = a.clone();
            set_sun(b["environment"].as_object_mut().unwrap(), az, el, height);
            (super::super::history::change(&a, &b).unwrap().what, b["environment"].clone())
        };
        let new = super::super::fresh::scene()["environment"].clone();
        assert_eq!(named(new.clone(), -40.0, 12.0, true).0, "sun elevation");
        assert_eq!(named(new, 15.0, 38.0, false).0, "sun azimuth");
        let (what, env) = named(json!({ "preset": "golden" }), 20.0, 12.0, true);
        assert_eq!((what.as_str(), env["sun_azimuth"].as_f64(), env["sun_elevation"].as_f64()), ("sun elevation", Some(20.0), Some(12.0)));
        let (_, env) = named(json!({ "sun_direction": [0, 1, 1] }), 20.0, 12.0, true);
        assert_eq!((env.get("sun_direction"), env["sun_azimuth"].as_f64()), (None, Some(20.0)));
    }
}

//! A scene as an assistant writes it over the control socket, read before it
//! is compiled: a shape, a field, a material or a pattern that does not
//! exist is named with where in the tree it stands and the nearest one that
//! does. The compiler says less: it names the object alone, takes no notice
//! of a field it does not know, and answers a wrong name with every name
//! there is.

use super::schema;
use crate::scene::json::{MaterialDef, NodeDef};
use crate::scene::tex;
use serde::Deserialize;
use serde_json::{Map, Value, json};

/// What others call it, and what it is called here.
const MEANT: &[(&str, &str)] = &[
    ("cube", "box"),
    ("cuboid", "box"),
    ("block", "box"),
    ("ball", "sphere"),
    ("tube", "cylinder"),
    ("pipe", "cylinder"),
    ("disc", "cylinder"),
    ("disk", "cylinder"),
    ("ring", "torus"),
    ("donut", "torus"),
    ("ground", "plane"),
    ("pyramid", "octahedron"),
    ("subtract", "difference"),
    ("subtraction", "difference"),
    ("lathe", "revolve"),
    ("pos", "position"),
    ("translate", "position"),
    ("translation", "position"),
    ("rotate", "rotation"),
    ("euler", "rotation"),
    ("dimensions", "size"),
    ("extents", "size"),
    ("width", "size"),
    ("depth", "size"),
    ("height", "size"),
    ("bevel", "rounding"),
    ("corner_radius", "rounding"),
    ("minor_radius", "thickness"),
    ("tube_radius", "thickness"),
    ("radius_top", "top_radius"),
    ("parts", "children"),
    ("objects", "children"),
    ("base_color", "color"),
    ("albedo", "color"),
    ("metalness", "metallic"),
    ("metal", "metallic"),
    ("glow", "emission"),
    ("emissive", "emission"),
    ("light", "emission"),
    ("opacity", "transmission"),
    ("alpha", "transmission"),
    ("transparency", "transmission"),
    ("pattern", "texture"),
    ("planks", "wood"),
    ("tiles", "hexagons"),
    ("cobbles", "cells"),
    ("fabric", "weave"),
    ("cloth", "weave"),
];

/// The furthest from the middle of the world a thing may be put, metres.
const FURTHEST: f64 = 1e7;

/// How many letters are to be changed, added or left out to make one word
/// of the other.
fn letters(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, c) in a.chars().enumerate() {
        let mut corner = row[0];
        row[0] = i + 1;
        for (j, d) in b.iter().enumerate() {
            let next = (corner + (c != *d) as usize).min(row[j] + 1).min(row[j + 1] + 1);
            corner = std::mem::replace(&mut row[j + 1], next);
        }
    }
    row[b.len()]
}

/// The one of `names` most likely meant by `word`, if any is near it.
pub fn nearest<'a>(word: &str, names: impl IntoIterator<Item = &'a str>) -> Option<&'a str> {
    let plain = |s: &str| s.to_lowercase().replace([' ', '-'], "_").replace("colour", "color");
    let w = plain(word);
    let mut best: Option<(usize, &str)> = None;
    for n in names {
        let p = plain(n);
        let far = if p == w || MEANT.contains(&(w.as_str(), n)) {
            0
        } else {
            let d = letters(&w, &p);
            // (a word inside the other: "wine glass" for "glass")
            let within = w.len() >= 3 && p.len() >= 3 && (p.contains(&w) || w.contains(&p));
            if within { d.min(2) } else if d <= (w.chars().count() / 3).max(1) { d } else { continue }
        };
        if best.is_none_or(|b| far < b.0) {
            best = Some((far, n));
        }
    }
    best.map(|b| b.1)
}

/// ": wood?", or what there is where nothing is near.
fn or_near<'a>(word: &str, names: impl IntoIterator<Item = &'a str> + Clone, most: usize) -> String {
    if let Some(n) = nearest(word, names.clone()) {
        return format!(" (did you mean '{n}'?)");
    }
    let all: Vec<&str> = names.into_iter().collect();
    let more = if all.len() > most { ", ..." } else { "" };
    if all.is_empty() { String::new() } else { format!(" (there are: {}{more})", all[..all.len().min(most)].join(", ")) }
}

/// serde's "unknown field `colour`, expected one of `color`, `roughness`..."
/// with the nearest name in place of the list, where one is near.
pub fn shorter(e: &str) -> String {
    let Some((head, rest)) = e.split_once(", expected one of ").or_else(|| e.split_once(", there are no fields")) else { return e.to_string() };
    let names: Vec<&str> = rest.split('`').skip(1).step_by(2).collect();
    match head.rsplit('`').nth(1) {
        Some(word) if !names.is_empty() => format!("{head}{}", or_near(word, names.iter().copied(), 40)),
        _ => e.to_string(),
    }
}

/// What a scene's nodes may name, and what was found in them.
pub struct Words<'a> {
    /// the scene's own materials, and the library's
    pub materials: &'a [String],
    pub library: &'a [String],
    /// what is wrong (nothing is changed then), and what is passed over
    pub errors: Vec<String>,
    pub warnings: Vec<String>,
    /// the library's materials the nodes name that the scene does not have
    pub wanted: Vec<String>,
}

impl<'a> Words<'a> {
    pub fn new(materials: &'a [String], library: &'a [String]) -> Words<'a> {
        Words { materials, library, errors: Vec::new(), warnings: Vec::new(), wanted: Vec::new() }
    }

    /// Reads a node and its parts; `path` is what it is called.
    pub fn node(&mut self, n: &Value, path: &str) {
        let Some(o) = n.as_object() else {
            self.errors.push(format!("{path}: a node is a JSON object, not {}", brief(n)));
            return;
        };
        let Some(ty) = o.get("type").and_then(Value::as_str) else {
            self.errors.push(format!("{path}: no \"type\" (box, sphere, cylinder, union, ...)"));
            return;
        };
        let Some(shape) = schema::shape(ty) else {
            self.errors.push(format!("{path}: no shape '{ty}'{}", or_near(ty, schema::SHAPES.iter().map(|s| s.ty), 60)));
            return;
        };
        if let Some(m) = o.get("material") {
            self.material(m, path);
        }
        // (it would be gone without a word: 1e300 is no place at all)
        if o.get("position").and_then(super::doc::as_vec3).is_some_and(|p| p.iter().any(|x| x.abs() > FURTHEST)) {
            self.errors.push(format!("{path}: position {}: more than {:.0} km away", brief(&o["position"]), FURTHEST / 1e3));
        }
        let head = head_of(o);
        match NodeDef::deserialize(&head) {
            Err(e) => {
                // the field it fails on: the one without which it does not
                let field = head.as_object().into_iter().flatten().map(|(k, _)| k.as_str()).filter(|k| *k != "type").find(|k| {
                    let mut without = head.clone();
                    without.as_object_mut().map(|o| o.remove(*k));
                    NodeDef::deserialize(&without).is_ok()
                });
                let e = shorter(&e.to_string());
                // (a material's own faults are told already)
                if field != Some("material") || !self.errors.iter().any(|x| x.starts_with(&format!("{path}: material"))) {
                    self.errors.push(match field {
                        Some(k) => format!("{path}: {k} {}: {e}", brief(&head[k])),
                        None => format!("{path}: {e}"),
                    });
                }
            }
            Ok(def) => {
                // (every field it has: the compiler passes over the others)
                let known = serde_json::to_value(&def).unwrap_or(Value::Null);
                let all: Vec<&str> = shape.fields.iter().chain(schema::COMMON).map(|f| f.0).collect();
                for k in o.keys().filter(|k| *k != "type" && !all.contains(&k.as_str()) && known.get(k.as_str()).is_none()) {
                    self.warnings.push(format!("{path}: {ty} has no field '{k}', passed over{}", or_near(k, all.iter().copied(), 20)));
                }
            }
        }
        for (i, kid) in o.get("children").and_then(Value::as_array).into_iter().flatten().enumerate() {
            let name = part_name(kid, i);
            self.node(kid, &format!("{path}/{name}"));
        }
        for k in ["child", "emit"] {
            if let Some(kid) = o.get(k) {
                self.node(kid, &format!("{path}/{k}"));
            }
        }
    }

    /// A node's material: a name, or all of one.
    fn material(&mut self, m: &Value, path: &str) {
        match m {
            Value::String(name) => {
                if self.materials.contains(name) || self.wanted.contains(name) {
                    return;
                }
                if self.library.contains(name) {
                    self.wanted.push(name.clone());
                    return;
                }
                let near = or_near(name, self.materials.iter().chain(self.library).map(String::as_str), 40);
                self.errors.push(format!("{path}: material '{name}' is neither the scene's nor the library's{near}"));
            }
            Value::Object(o) => self.definition(o, &format!("{path}: material")),
            Value::Null => {}
            _ => self.errors.push(format!("{path}: material {}: a name or a material object", brief(m))),
        }
    }

    /// A material's fields.
    pub fn definition(&mut self, o: &Map<String, Value>, path: &str) {
        let before = self.errors.len();
        for (k, v) in o {
            // (a field may have an older name: the reader knows)
            let unknown = || MaterialDef::deserialize(&json!({ k: v })).is_err_and(|e| e.to_string().starts_with("unknown field"));
            if !schema::MATERIAL.iter().any(|f| f.0 == k) && unknown() {
                self.errors.push(format!("{path}: no field '{k}'{}", or_near(k, schema::MATERIAL.iter().map(|f| f.0), 40)));
            } else if let ("texture" | "pattern" | "bump_pattern", Some(t)) = (k.as_str(), v.as_str())
                && tex::by_name(t).is_none()
            {
                self.errors.push(format!("{path}: no {} '{t}'{}", k.replace('_', " "), or_near(t, tex::PATTERNS.iter().map(|p| p.0), 40)));
            }
        }
        if self.errors.len() == before
            && let Err(e) = MaterialDef::deserialize(&Value::Object(o.clone()))
        {
            let field = o.keys().find(|k| {
                let mut without = o.clone();
                without.remove(*k);
                MaterialDef::deserialize(&Value::Object(without)).is_ok()
            });
            self.errors.push(format!("{path}: {}{}", field.map(|k| format!("{k} {}: ", brief(&o[k]))).unwrap_or_default(), shorter(&e.to_string())));
        }
    }

    /// What is wrong, in one message (the first few).
    pub fn refusal(&self) -> Result<(), String> {
        const MOST: usize = 8;
        if self.errors.is_empty() {
            return Ok(());
        }
        let mut said = self.errors[..self.errors.len().min(MOST)].join("\n");
        if self.errors.len() > MOST {
            said += &format!("\nand {} more", self.errors.len() - MOST);
        }
        Err(said + "\n(nothing was changed)")
    }
}

/// A node without its parts (they are read one by one).
fn head_of(o: &Map<String, Value>) -> Value {
    let mut head = o.clone();
    if head.get("children").is_some_and(Value::is_array) {
        head.insert("children".into(), json!([]));
    }
    for k in ["child", "emit"] {
        if head.contains_key(k) {
            head.insert(k.into(), json!({ "type": "sphere" }));
        }
    }
    // (told by itself)
    if head.get("material").is_some_and(|m| !m.is_object()) {
        head.remove("material");
    }
    Value::Object(head)
}

/// What a part is called in a path: its name, else its number in its group.
pub fn part_name(n: &Value, i: usize) -> String {
    n.get("name").and_then(Value::as_str).filter(|t| !t.is_empty()).map_or_else(|| i.to_string(), str::to_string)
}

/// A value as a message says it.
fn brief(v: &Value) -> String {
    let t = v.to_string();
    match t.char_indices().nth(60) {
        Some((end, _)) => format!("{}...", &t[..end]),
        None => t,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(n: Value) -> (Vec<String>, Vec<String>, Vec<String>) {
        let (scene, library) = (["oak".to_string()], ["glass".to_string(), "brushed steel".to_string()]);
        let mut w = Words::new(&scene, &library);
        w.node(&n, "cart");
        (w.errors, w.warnings, w.wanted)
    }

    #[test]
    fn the_nearest_name() {
        let shapes = || schema::SHAPES.iter().map(|s| s.ty);
        for (word, meant) in [("cube", "box"), ("Sphere", "sphere"), ("cylindre", "cylinder"), ("rounded box", "box"), ("torous", "torus")] {
            assert_eq!(nearest(word, shapes()), Some(meant), "{word}");
        }
        assert_eq!(nearest("xylophone", shapes()), None);
        assert_eq!(nearest("", shapes()), None);
        let fields = || schema::MATERIAL.iter().map(|f| f.0);
        assert_eq!(nearest("colour", fields()), Some("color"));
        assert_eq!(nearest("Colour2", fields()), Some("color2"));
        assert_eq!(nearest("metalness", fields()), Some("metallic"));
    }

    /// What is wrong is told with where it stands and what was meant.
    #[test]
    fn told_where_and_what() {
        let (e, w, wanted) = read(json!({ "type": "union", "children": [
            { "type": "box", "name": "bed", "size": 3, "material": "oak" },
            { "type": "cube" },
            { "type": "group", "children": [{ "type": "sphere", "material": { "colour": [1, 0, 0] } }, { "type": "torus", "material": { "texture": "planks" } }] },
            { "type": "cylinder", "radius": 1, "lenght": 2, "material": "glass" },
            { "type": "cylinder", "material": "brused steel" },
            { "radius": 2 }
        ] }));
        assert_eq!(e.len(), 6, "{e:#?}");
        assert!(e[0].starts_with("cart/bed: size 3: "), "{}", e[0]);
        assert_eq!(e[1], "cart/1: no shape 'cube' (did you mean 'box'?)");
        assert_eq!(e[2], "cart/2/0: material: no field 'colour' (did you mean 'color'?)");
        assert_eq!(e[3], "cart/2/1: material: no texture 'planks' (did you mean 'wood'?)");
        assert!(e[4].contains("did you mean 'brushed steel'?"), "{}", e[4]);
        assert!(e[5].contains("no \"type\""), "{}", e[5]);
        // (a field nothing reads is passed over, as it always was, and said)
        assert_eq!(w.len(), 1, "{w:?}");
        assert!(w[0].contains("cart/3: cylinder has no field 'lenght'"), "{}", w[0]);
        assert_eq!(wanted, ["glass"]);
    }

    /// A place out of the world is refused: the object was gone without a word.
    #[test]
    fn too_far_away_to_be_meant() {
        let (e, ..) = read(json!({ "type": "union", "children": [{ "type": "box", "name": "bed", "position": [1e300, 0, 0] }, { "type": "box", "position": [0, -9e6, 0] }] }));
        assert_eq!(e.len(), 1, "{e:?}");
        assert!(e[0].starts_with("cart/bed: position [1e+300,0,0]: more than 10000 km away") || e[0].starts_with("cart/bed: position [1e300,0,0]"), "{}", e[0]);
    }

    #[test]
    fn a_long_list_is_cut_to_the_nearest() {
        let e = serde_json::from_value::<MaterialDef>(json!({ "roughnes": 1 })).unwrap_err().to_string();
        assert_eq!(shorter(&e), "unknown field `roughnes` (did you mean 'roughness'?)");
        assert_eq!(shorter("the scene is not an object"), "the scene is not an object");
    }

    /// Nothing is found in the scenes that come with ray, nor in what Add
    /// puts in a scene.
    #[test]
    fn no_false_alarm() {
        let mut scenes: Vec<(String, Value)> = schema::shapes().iter().map(|s| (s.ty.to_string(), json!({ "objects": [serde_json::from_str::<Value>(s.new).unwrap()] }))).collect();
        for f in std::fs::read_dir("saves").unwrap().flatten().filter(|f| f.path().extension().is_some_and(|e| e == "json")) {
            let mut v: Value = serde_json::from_str(&std::fs::read_to_string(f.path()).unwrap()).unwrap();
            crate::scene::json::migrate(&mut v);
            scenes.push((f.path().display().to_string(), v));
        }
        for (name, v) in scenes {
            let own: Vec<String> = v.get("materials").and_then(Value::as_object).map(|m| m.keys().cloned().collect()).unwrap_or_default();
            let mut w = Words::new(&own, &[]);
            for (i, n) in v.get("objects").and_then(Value::as_array).into_iter().flatten().enumerate() {
                w.node(n, &part_name(n, i));
            }
            for (k, m) in v.get("materials").and_then(Value::as_object).into_iter().flatten() {
                w.definition(m.as_object().unwrap(), k);
            }
            // (these are there: cylinders asked for rounded edges, which they
            // do not have, and the water's buoys, capsules given a height,
            // where a capsule goes from "a" to "b")
            w.warnings.retain(|w| !w.contains(": cylinder has no field 'rounding'") && !w.contains(": capsule has no field 'height'"));
            assert!(w.errors.is_empty() && w.warnings.is_empty(), "{name}: {:?} {:?}", w.errors, w.warnings);
        }
    }
}

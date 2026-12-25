//! What an undo step is called: found by comparing the scene before it and
//! after it, so that whatever made the edit (the inspector, a handle, the
//! physics, an assistant over the MCP), the name says what will change back.

use super::doc;
use serde_json::{Map, Value};

/// What changed between two scenes: in words ("radius of glass ball"), and
/// where, by which two edits are known to be of the same thing (two crates
/// may share a name).
#[derive(Clone, Debug, PartialEq)]
pub struct Change {
    pub what: String,
    place: Vec<String>,
}

/// Names longer than this are cut (a menu's entry, a message).
const NAME_MOST: usize = 30;

/// What a node is called in a step's name.
pub fn name_of(n: &Value) -> String {
    let text = |k: &str| n.get(k).and_then(Value::as_str).filter(|t| !t.trim().is_empty());
    let name = text("name").map(str::to_string).or_else(|| text("type").map(|t| t.replace('_', " "))).unwrap_or_else(|| "an object".into());
    match name.char_indices().nth(NAME_MOST) {
        Some((end, _)) => format!("{}…", name[..end].trim_end()),
        None => name,
    }
}

fn pose(key: &str) -> bool {
    key == "position" || key == "rotation"
}

/// The keys whose values differ, in the order they stand.
fn differing<'a>(a: &'a Map<String, Value>, b: &'a Map<String, Value>) -> Vec<&'a str> {
    let gone = a.iter().filter(|(k, v)| b.get(*k) != Some(v)).map(|(k, _)| k.as_str());
    gone.chain(b.keys().filter(|k| !a.contains_key(*k)).map(String::as_str)).collect()
}

/// A material with every setting written out, as the editor writes it back
/// (one of a scene file may leave most of them out: its first edit was then
/// of all of them).
fn filled(m: &Map<String, Value>) -> Map<String, Value> {
    let all = serde_json::from_value::<crate::scene::json::MaterialDef>(Value::Object(m.clone())).and_then(serde_json::to_value);
    match all {
        Ok(Value::Object(m)) => m,
        _ => m.clone(),
    }
}

/// The settings that differ between two materials.
fn settings(a: &Map<String, Value>, b: &Map<String, Value>) -> Vec<String> {
    let (a, b) = (filled(a), filled(b));
    differing(&a, &b).into_iter().map(str::to_string).collect()
}

/// A setting as a name says it.
fn said(key: &str) -> String {
    key.replace("color", "colour").replace('_', " ")
}

/// Whether two nodes are the same but perhaps for where they are.
fn same_but_pose(a: &Value, b: &Value) -> bool {
    match (a.as_object(), b.as_object()) {
        (Some(a), Some(b)) => differing(a, b).into_iter().all(pose),
        _ => a == b,
    }
}

/// What changed in a node, at `place`: its own fields, or its one part's
/// that did.
fn in_node(a: &Value, b: &Value, mut place: Vec<String>) -> Option<Change> {
    let (Some(x), Some(y)) = (a.as_object(), b.as_object()) else { return (a != b).then(|| Change { what: format!("change {}", name_of(b)), place }) };
    let keys = differing(x, y);
    // (what it was called: renamed, that is the name it goes back to)
    let name = name_of(a);
    let key = *keys.iter().find(|k| !pose(k)).or(keys.first())?;
    place.push(key.to_string());
    let what = match key {
        "position" => format!("move {name}"),
        "rotation" => format!("turn {name}"),
        "scale" => format!("scale {name}"),
        "disabled" => format!("{} {name}", if y.get("disabled").and_then(Value::as_bool).unwrap_or(false) { "hide" } else { "show" }),
        "children" | "child" | "emit" => {
            let (p, q) = (doc::children(a), doc::children(b));
            if p.len() == q.len() {
                let i = (0..p.len()).find(|&i| p[i] != q[i])?;
                place.push(i.to_string());
                return in_node(p[i], q[i], place);
            }
            format!("parts of {name}")
        }
        "material" => match (x.get(key).and_then(Value::as_object), y.get(key).and_then(Value::as_object)) {
            (Some(m), Some(n)) => {
                let parts = settings(m, n);
                // (one setting by its name; a new material is all of them)
                let what = if let [k] = &parts[..] { format!("{} of {name}", said(k)) } else { format!("material of {name}") };
                place.extend(parts);
                what
            }
            _ => format!("material of {name}"),
        },
        "type" => format!("change {name}"),
        "gravity" => format!("falling of {name}"),
        k => format!("{} of {name}", said(k)),
    };
    Some(Change { what, place })
}

/// The environment's fields that the panel calls something else.
fn env_name(key: &str) -> String {
    match key {
        "preset" => "sky preset".into(),
        "sky_zenith" => "sky overhead".into(),
        "sky_horizon" => "sky at horizon".into(),
        "clouds" => "cloud cover".into(),
        "sun_direction" => "sun direction".into(),
        "ambient" => "ambient light".into(),
        k => said(k),
    }
}

/// What changed in the list of objects. `moves`: only where they are has,
/// which the physics does to others while one is edited: said last.
fn in_objects(a: &[Value], b: &[Value], moves: bool) -> Option<Change> {
    let at = |i: usize| vec!["objects".to_string(), i.to_string()];
    if a.len() != b.len() {
        if moves {
            return None;
        }
        // the ones that came or went stand where the lists part
        let i = a.iter().zip(b).take_while(|(x, y)| same_but_pose(x, y)).count();
        let (more, verb, n) = if b.len() > a.len() { (b, "add", b.len() - a.len()) } else { (a, "delete", a.len() - b.len()) };
        let what = if n == 1 { format!("{verb} {}", name_of(&more[i.min(more.len() - 1)])) } else { format!("{verb} {n} objects") };
        return Some(Change { what, place: at(i) });
    }
    let other: Vec<usize> = (0..a.len()).filter(|&i| if moves { a[i] != b[i] } else { !same_but_pose(&a[i], &b[i]) }).collect();
    match other[..] {
        [] => None,
        [i] => in_node(&a[i], &b[i], at(i)),
        _ => Some(Change { what: format!("{} {} objects", if moves { "move" } else { "change" }, other.len()), place: vec!["objects".into()] }),
    }
}

/// What changed from scene `a` to scene `b` (none: nothing that is an edit;
/// the camera and the render settings are what saving writes).
pub fn change(a: &Value, b: &Value) -> Option<Change> {
    let empty = Map::new();
    fn list(d: &Value) -> &[Value] {
        d.get("objects").and_then(Value::as_array).map_or(&[], Vec::as_slice)
    }
    fn map<'a>(d: &'a Value, k: &str, empty: &'a Map<String, Value>) -> &'a Map<String, Value> {
        d.get(k).and_then(Value::as_object).unwrap_or(empty)
    }
    if let Some(c) = in_objects(list(a), list(b), false) {
        return Some(c);
    }
    if let Some(k) = differing(map(a, "environment", &empty), map(b, "environment", &empty)).first() {
        return Some(Change { what: env_name(k), place: vec!["environment".into(), k.to_string()] });
    }
    let (mats, was) = (map(b, "materials", &empty), map(a, "materials", &empty));
    if let Some(name) = differing(was, mats).first() {
        let mut place = vec!["materials".to_string(), name.to_string()];
        let (m, n) = (was.get(*name).and_then(Value::as_object), mats.get(*name).and_then(Value::as_object));
        let parts = m.zip(n).map(|(m, n)| settings(m, n)).unwrap_or_default();
        let what = if let [k] = &parts[..] { format!("{} of material {name}", said(k)) } else { format!("material {name}") };
        place.extend(parts);
        return Some(Change { what, place });
    }
    let whole = differing(a.as_object().unwrap_or(&empty), b.as_object().unwrap_or(&empty));
    if let Some(k) = whole.into_iter().find(|k| !["objects", "environment", "materials", "camera", "render"].contains(k)) {
        return Some(Change { what: if k == "views" { "saved views".into() } else { k.replace('_', " ") }, place: vec![k.into()] });
    }
    in_objects(list(a), list(b), true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn scene() -> Value {
        json!({
            "camera": { "position": [0, 1, 5] },
            "environment": { "preset": "golden", "fog_density": 0.001 },
            "materials": { "brass": { "color": [1, 0.8, 0.3], "roughness": 0.2 } },
            "objects": [
                { "type": "sphere", "name": "glass ball", "radius": 1, "position": [0, 1, 0], "material": { "color": [1, 1, 1], "roughness": 0.1 } },
                { "type": "box", "position": [3, 1, 0] },
                { "type": "box", "position": [6, 1, 0] },
                { "type": "union", "name": "lamp", "children": [{ "type": "cone", "name": "shade" }, { "type": "cylinder" }] }
            ]
        })
    }

    fn step(edit: impl FnOnce(&mut Value)) -> String {
        let (a, mut b) = (scene(), scene());
        edit(&mut b);
        change(&a, &b).map_or("nothing".into(), |c| c.what)
    }

    /// Every kind of edit has a name that says what it did, whatever else the
    /// physics moved meanwhile.
    #[test]
    fn edits_are_named() {
        assert_eq!(step(|_| {}), "nothing");
        assert_eq!(step(|s| s["objects"][0]["radius"] = json!(2)), "radius of glass ball");
        assert_eq!(step(|s| s["objects"][1]["position"] = json!([3, 2, 0])), "move box");
        assert_eq!(step(|s| s["objects"][1]["rotation"] = json!([0, 20, 0])), "turn box");
        assert_eq!(step(|s| s["objects"][1]["disabled"] = json!(true)), "hide box");
        assert_eq!(step(|s| s["objects"][0]["name"] = json!("marble")), "name of glass ball");
        assert_eq!(step(|s| s["objects"][0]["material"]["roughness"] = json!(0.5)), "roughness of glass ball");
        assert_eq!(step(|s| s["objects"][0]["material"] = json!("brass")), "material of glass ball");
        // (the editor writes a material back with every setting in it)
        assert_eq!(step(|s| s["objects"][0]["material"] = Value::Object(filled(json!({ "color": [1, 0, 0], "roughness": 0.1 }).as_object().unwrap()))), "colour of glass ball");
        assert_eq!(step(|s| s["objects"][3]["children"][0]["angle"] = json!(5)), "angle of shade");
        assert_eq!(step(|s| s["environment"]["fog_density"] = json!(0.01)), "fog density");
        assert_eq!(step(|s| s["materials"]["brass"]["roughness"] = json!(0.6)), "roughness of material brass");
        assert_eq!(step(|s| s["views"] = json!([{ "name": "one" }])), "saved views");
        // (what saving writes is no edit)
        assert_eq!(step(|s| s["camera"]["position"] = json!([9, 9, 9])), "nothing");
        // an edit while two others fall; and those alone
        let fall = |s: &mut Value| (s["objects"][1]["position"], s["objects"][2]["position"]) = (json!([3, 0, 0]), json!([6, 0, 0]));
        assert_eq!(step(|s| { fall(s); s["objects"][0]["radius"] = json!(2) }), "radius of glass ball");
        assert_eq!(step(|s| { fall(s); s["environment"]["sky"] = json!("stars") }), "sky");
        assert_eq!(step(fall), "move 2 objects");
    }

    #[test]
    fn what_came_and_went_is_named() {
        let objects = |s: &mut Value, f: &dyn Fn(&mut Vec<Value>)| f(s["objects"].as_array_mut().unwrap());
        assert_eq!(step(|s| objects(s, &|o| o.push(json!({ "type": "nurbs_tube" })))), "add nurbs tube");
        assert_eq!(step(|s| objects(s, &|o| o.insert(1, json!({ "type": "sphere", "name": "glass ball copy" })))), "add glass ball copy");
        assert_eq!(step(|s| objects(s, &|o| { o.remove(0); })), "delete glass ball");
        assert_eq!(step(|s| objects(s, &|o| { o.truncate(1); })), "delete 3 objects");
        assert_eq!(step(|s| s["objects"] = json!([])), "delete 4 objects");
        let long = step(|s| objects(s, &|o| o.push(json!({ "type": "box", "name": "a name of a great many letters, far too long" }))));
        assert!(long.ends_with('…') && long.chars().count() < 40, "{long}");
    }

    /// Two edits of one thing have one place, of two things two, whatever
    /// their names.
    #[test]
    fn places_tell_like_from_like() {
        let one = |i: usize, key: &str, v: Value| {
            let (a, mut b) = (scene(), scene());
            b["objects"][i][key] = v;
            change(&a, &b).unwrap()
        };
        assert_eq!(one(1, "size", json!(1)), one(1, "size", json!(2)));
        assert_eq!(one(1, "size", json!(1)).what, one(2, "size", json!(1)).what);
        assert_ne!(one(1, "size", json!(1)), one(2, "size", json!(1)));
        assert_ne!(one(1, "size", json!(1)), one(1, "round", json!(1)));
    }
}

//! Where an assistant puts things over the control socket: "on the table",
//! "against the back wall", "under the ceiling", in place of heights and
//! half sizes it would have to work out (and gets wrong by the thickness of
//! a board). An object goes as far as it can until its surface meets the
//! other's (solid.rs): nothing falls, nothing else moves. "On" what is below
//! means what Edit > Arrange > Set down means by it (`Solids::rest`).

use super::doc;
use super::solid::{DOWN, Other, Solids, UP, Way, still};
use crate::math::Vec3;
use serde_json::Value;

/// What an object is put to: whatever is there, or an object by index.
#[derive(Clone, Copy, Debug, PartialEq)]
enum To {
    Any,
    One(usize),
}

/// A `place`, read: {"on": "table"}, {"against": "back wall", "gap": 0.05}...
#[derive(Clone, Debug, Default)]
pub struct Place {
    on: Option<To>,
    under: Option<To>,
    against: Option<usize>,
    side: Option<Way>,
    gap: f32,
}

/// The sides of an object: what they are called, and the way out of it there.
const SIDES: [(&str, usize, f32); 8] = [("left", 0, -1.0), ("-x", 0, -1.0), ("right", 0, 1.0), ("+x", 0, 1.0), ("back", 2, -1.0), ("-z", 2, -1.0), ("front", 2, 1.0), ("+z", 2, 1.0)];

const KEYS: [&str; 5] = ["on", "under", "against", "side", "gap"];

/// Reads a `place`; `find` knows the objects by name or index.
pub fn read(v: &Value, find: &mut dyn FnMut(&Value) -> Result<usize, String>) -> Result<Place, String> {
    let how = "place is {\"on\": object or true (what is below)} or {\"under\": ...}, and/or {\"against\": object, \"side\": \"left\" / \"right\" / \"front\" / \"back\" of it}, with \"gap\" in metres";
    let Some(o) = v.as_object() else { return Err(how.into()) };
    if let Some(k) = o.keys().find(|k| !KEYS.contains(&k.as_str())) {
        return Err(format!("place has no '{k}': {how}"));
    }
    let mut to = |k: &str| -> Result<Option<To>, String> {
        match o.get(k) {
            None | Some(Value::Null | Value::Bool(false)) => Ok(None),
            Some(Value::Bool(true)) => Ok(Some(To::Any)),
            Some(x) => find(x).map(|i| Some(To::One(i))).map_err(|e| format!("place {k}: {e}")),
        }
    };
    let against = match to("against")? {
        Some(To::Any) => return Err("place against: which object?".into()),
        Some(To::One(i)) => Some(i),
        None => None,
    };
    let side = match o.get("side").filter(|s| !s.is_null()) {
        None => None,
        Some(s) => {
            let name = s.as_str().unwrap_or("").trim().to_lowercase();
            let s = SIDES.iter().find(|x| x.0 == name).ok_or_else(|| format!("place side {s}: it is \"left\" (-x), \"right\" (+x), \"front\" (+z) or \"back\" (-z)"))?;
            Some(Way { axis: s.1, sign: s.2 })
        }
    };
    let gap = match o.get("gap") {
        None | Some(Value::Null) => 0.0,
        Some(g) => g.as_f64().ok_or_else(|| format!("place gap {g}: a number of metres"))? as f32,
    };
    let p = Place { on: to("on")?, under: to("under")?, against, side, gap };
    if p.on.is_some() && p.under.is_some() {
        return Err("place: on or under, not both".into());
    }
    if p.on.is_none() && p.under.is_none() && p.against.is_none() {
        return Err(how.into());
    }
    if !p.gap.is_finite() {
        return Err("place gap: metres".into());
    }
    Ok(p)
}

/// Puts object `a` where `p` says, in `s` (its `moved` tells how far it
/// went). `stood`: the object was given a position; else it is centred on
/// what it is put to, and comes from outside. Whether it was measured whole:
/// false where the time was up first (`Solids::until`).
pub fn put(s: &mut Solids, a: usize, p: &Place, stood: bool, name: &dyn Fn(usize) -> String) -> Result<bool, String> {
    let of = |s: &Solids, i: usize| s.bounds(i).filter(|b| b.is_finite());
    let Some(own) = of(s, a) else { return Err(format!("{}: it has no end, or nothing solid: it cannot be placed", name(a))) };
    let itself = |t: Option<To>| matches!(t, Some(To::One(b)) if s.owner(b) == a);
    if itself(p.on) || itself(p.under) || p.against.is_some_and(|b| s.owner(b) == a) {
        return Err(format!("{}: placed by itself", name(a)));
    }
    if !stood {
        let one = |t: Option<To>| t.and_then(|t| if let To::One(i) = t { Some(i) } else { None });
        if let Some(b) = one(p.on).or(one(p.under)).or(p.against).and_then(|b| of(s, b)) {
            let to = b.center() - own.center();
            s.shift(a, Vec3::new(to.x, if p.against.is_some() && p.on.is_none() && p.under.is_none() { to.y } else { 0.0 }, to.z));
        }
    }
    let upright = |s: &mut Solids| -> Result<(), String> {
        let (to, way) = match (p.on, p.under) {
            (Some(t), _) => (t, DOWN),
            (_, Some(t)) => (t, UP),
            _ => return Ok(()),
        };
        let w = match to {
            To::Any => s.sweep(a, Other::AllBut(&[a]), way),
            // (onto the top of it; one that is given a height in the midst of
            // it, a shelf's say, comes down from there)
            To::One(b) => s.sweep_from(a, Other::One(b), way, !stood || s.past(a, b, way)),
        };
        let Some(w) = w else {
            return Err(match to {
                To::Any => format!("{}: nothing {} it from where it stands", name(a), if way == DOWN { "below" } else { "above" }),
                To::One(b) => format!("{}: not {} {} there{}", name(a), if way == DOWN { "above" } else { "below" }, name(b), beside(s, a, b, [0, 2])),
            });
        };
        // (beside a wall on the floor the gap is the wall's)
        let gap = if p.against.is_some() { 0.0 } else { p.gap };
        // (it stands there, but for a hair: its numbers stay as they are)
        if to == To::Any && gap == 0.0 && w.travel.abs() <= still(own.size().max_comp()) {
            return Ok(());
        }
        s.shift(a, way.dir() * (w.travel - gap));
        Ok(())
    };
    upright(s)?;
    if let Some(b) = p.against {
        let across = [Way { axis: 0, sign: 1.0 }, Way { axis: 0, sign: -1.0 }, Way { axis: 2, sign: 1.0 }, Way { axis: 2, sign: -1.0 }];
        let go = match p.side {
            // on that side of it, coming from outside; or, standing in the
            // midst of it (a room of one piece), to that side from within
            Some(side) => {
                let within = of(s, b).zip(of(s, a)).is_some_and(|(b, a)| {
                    let c = a.center();
                    (0..3).all(|k| c.get(k) > b.min.get(k) && c.get(k) < b.max.get(k))
                });
                let inner = if within { s.sweep(a, Other::One(b), side).filter(|w| w.travel > -own.size().get(side.axis) * 0.5).map(|w| (side, w)) } else { None };
                inner.or_else(|| s.sweep_from(a, Other::One(b), side.back(), true).map(|w| (side.back(), w)))
            }
            // the side it is nearest to
            None => across.into_iter().filter_map(|w| Some((w, s.sweep(a, Other::One(b), w)?))).min_by(|x, y| x.1.travel.abs().total_cmp(&y.1.travel.abs())),
        };
        let Some((way, w)) = go else {
            let axes = p.side.map_or([0, 2], |s| [2 - s.axis, 1]);
            return Err(format!("{}: goes past {}{}", name(a), name(b), beside(s, a, b, axes)));
        };
        s.shift(a, way.dir() * (w.travel - p.gap));
        // (what it stands on there may be another height)
        upright(s)?;
    }
    Ok(!s.late())
}

/// Why two objects do not meet: where each is along these axes.
fn beside(s: &Solids, a: usize, b: usize, axes: [usize; 2]) -> String {
    let (Some(x), Some(y)) = (s.bounds(a), s.bounds(b)) else { return ": nothing solid of it".into() };
    let apart: Vec<String> = axes
        .into_iter()
        .filter(|&k| x.min.get(k) >= y.max.get(k) || x.max.get(k) <= y.min.get(k))
        .map(|k| format!("{} {:.2} to {:.2}, the other {:.2} to {:.2}", ["x", "y", "z"][k], x.min.get(k), x.max.get(k), y.min.get(k), y.max.get(k)))
        .collect();
    if apart.is_empty() { String::new() } else { format!(" (it spans {}): give it a position there", apart.join("; ")) }
}

/// A node's position with what it was moved by.
pub fn moved(node: &Value, by: Vec3) -> Value {
    let p = node.get("position").and_then(doc::as_vec3).unwrap_or([0.0; 3]);
    // (rounded here: a hair under nothing is nothing, not -0)
    let r = |x: f64| (x * 1e4).round() / 1e4 + 0.0;
    doc::vec3([r(p[0] + by.x as f64), r(p[1] + by.y as f64), r(p[2] + by.z as f64)])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene::{Scene, TerrainCache};
    use serde_json::json;

    /// Places the last of `objects` and gives its position then.
    fn put_last(objects: Value, place: Value) -> Result<[f64; 3], String> {
        let last = objects.as_array().unwrap().len() - 1;
        put_nth(objects, last, place)
    }

    fn put_nth(objects: Value, a: usize, place: Value) -> Result<[f64; 3], String> {
        let list = objects.as_array().unwrap().clone();
        let n = list.len();
        let s = Scene::from_value(&json!({ "objects": objects }), &mut TerrainCache::default()).unwrap();
        assert!(s.problems.is_empty(), "{:?}", s.problems);
        let mut find = |v: &Value| list.iter().position(|o| o.get("name") == Some(v)).ok_or("no such object".to_string());
        let p = read(&place, &mut find)?;
        let mut solids = Solids::new(&s, n);
        put(&mut solids, a, &p, list[a].get("position").is_some(), &|i| list[i]["name"].as_str().unwrap_or("it").to_string())?;
        Ok(doc::as_vec3(&moved(&list[a], solids.moved(a))).unwrap())
    }

    fn is(p: Result<[f64; 3], String>, q: [f64; 3]) {
        let p = p.unwrap();
        assert!((0..3).all(|k| (p[k] - q[k]).abs() < 1.5e-3), "{p:?}, not {q:?}");
    }

    /// A thing stands on what is below it: not on what stands on it or in it,
    /// whatever the heights and however roomy its box.
    #[test]
    fn what_is_on_it_or_in_it_is_no_floor() {
        let floor = json!({ "type": "box", "name": "floor", "size": [5, 0.1, 4], "position": [0, -0.05, 0] });
        let first = |things: Value, at: [f64; 3]| {
            let mut l = vec![floor.clone()];
            l.extend(things.as_array().unwrap().clone());
            for on in [json!({ "on": true }), json!({ "on": "floor" })] {
                is(put_nth(json!(l), 1, on), at);
            }
        };
        for k in 0..30 {
            let d = k as f64 * 0.0007 - 0.001;
            first(
                json!([
                    { "type": "union", "name": "table", "position": [0, 0.02, 0], "children": [{ "type": "box", "size": [1.2, 0.04, 0.7], "position": [0, 0.73, 0] }, { "type": "mirror", "axes": "xz", "child": { "type": "box", "size": [0.05, 0.71, 0.05], "position": [0.55, 0.355, 0.3] } }] },
                    { "type": "cylinder", "name": "cup", "radius": 0.04, "height": 0.1, "position": [0.2, 0.82 + d, 0.1] }
                ]),
                [0.0, 0.0, 0.0],
            );
        }
        first(
            json!([
                { "type": "difference", "name": "bowl", "position": [0, 0.32, 0], "children": [{ "type": "sphere", "radius": 0.3 }, { "type": "sphere", "radius": 0.27 }, { "type": "box", "size": [1, 0.6, 1], "position": [0, 0.35, 0] }] },
                { "type": "sphere", "name": "apple", "radius": 0.04, "position": [0, 0.095, 0] }
            ]),
            [0.0, 0.3, 0.0],
        );
        first(
            json!([
                { "type": "union", "smooth": 0.05, "name": "stool", "position": [0, 0.02, 0], "children": [{ "type": "box", "size": [0.4, 0.04, 0.4], "position": [0, 0.43, 0] }, { "type": "cylinder", "radius": 0.1, "height": 0.42, "position": [0, 0.21, 0] }] },
                { "type": "cylinder", "name": "cup", "radius": 0.04, "height": 0.1, "position": [0.1, 0.52, 0.1] }
            ]),
            [0.0, 0.0, 0.0],
        );
        first(
            json!([
                { "type": "difference", "name": "room", "position": [0, 1.55, 0], "children": [{ "type": "box", "size": [5, 3, 4] }, { "type": "box", "size": [4.8, 2.8, 3.8] }] },
                { "type": "box", "name": "chest", "size": [0.6, 0.5, 0.4], "position": [0.3, 0.4, 0.2] }
            ]),
            [0.0, 1.5, 0.0],
        );
        // sunk into the floor it comes up; books side by side, a hair in one
        // another, stay where they are; a chest in a carpet, or out of the
        // floor into one let into that, comes up onto it
        first(json!([{ "type": "box", "name": "chest", "size": [0.6, 0.5, 0.4], "position": [0, 0.21, 0] }]), [0.0, 0.25, 0.0]);
        for i in 1..12 {
            let row: Vec<Value> = (0..12).map(|i| json!({ "type": "box", "name": format!("book {i}"), "size": [0.0301, 0.2, 0.15], "position": [0.03 * i as f64, 0.1, 0] })).collect();
            let all: Vec<Value> = [floor.clone()].into_iter().chain(row).collect();
            is(put_nth(json!(all), i, json!({ "on": true })), [0.03 * (i - 1) as f64, 0.1, 0.0]);
        }
        for (y, thick) in [(0.26, 0.02), (0.21, 0.03)] {
            let carpet = json!([floor, { "type": "box", "name": "chest", "size": [0.6, 0.5, 0.4], "position": [0, y, 0] }, { "type": "box", "name": "carpet", "size": [2, thick, 2], "position": [0, 0.02 - thick * 0.5, 0] }]);
            is(put_nth(carpet, 1, json!({ "on": true })), [0.0, 0.27, 0.0]);
        }
    }

    /// Onto the top of a thing with shelves, unless a height within it or the
    /// board itself is named.
    #[test]
    fn on_a_bookcase_or_on_a_shelf_of_it() {
        let case = |low: f64| json!({ "type": "union", "name": "bookcase", "children": [
            { "type": "box", "name": "low", "size": [0.8, 0.02, 0.3], "position": [0, low, 0] }, { "type": "box", "name": "middle", "size": [0.8, 0.02, 0.3], "position": [0, 0.6, 0] }, { "type": "box", "name": "top", "size": [0.8, 0.02, 0.3], "position": [0, 1.19, 0] },
            { "type": "box", "size": [0.02, 1.2, 0.3], "position": [0.39, 0.6, 0] }, { "type": "box", "size": [0.02, 1.2, 0.3], "position": [-0.39, 0.6, 0] } ] });
        let vase = |p: Value| {
            let mut v = json!({ "type": "cylinder", "name": "vase", "radius": 0.05, "height": 0.25 });
            if !p.is_null() {
                v["position"] = p;
            }
            v
        };
        for low in [0.01, 0.05, 0.1] {
            is(put_last(json!([case(low), vase(Value::Null)]), json!({ "on": "bookcase" })), [0.0, 1.325, 0.0]);
            is(put_last(json!([case(low), vase(json!([0.1, 0, 0]))]), json!({ "on": "bookcase" })), [0.1, 1.325, 0.0]);
            is(put_last(json!([case(low), vase(json!([0.1, 0.8, 0]))]), json!({ "on": "bookcase" })), [0.1, 0.735, 0.0]);
        }
        // (by the board: it alone is compiled after the scene's objects)
        let board = crate::ui::solid::parts_alone(&case(0.01), &[&[1]]);
        let l = json!([case(0.01), vase(Value::Null), board]);
        let s = Scene::from_value(&json!({ "objects": l }), &mut TerrainCache::default()).unwrap();
        let mut solids = Solids::with_parts(&s, 2, vec![0]);
        let p = read(&json!({ "on": "x" }), &mut |_| Ok(2)).unwrap();
        assert!(put(&mut solids, 1, &p, false, &|i| i.to_string()).unwrap());
        assert!((solids.moved(1).y - 0.735).abs() < 1e-3, "{:?}", solids.moved(1));
        // and the board is in nobody's way
        solids.shift(1, Vec3::new(0.0, 1.0, 0.0));
        put(&mut solids, 1, &read(&json!({ "on": true }), &mut |_| Err("".into())).unwrap(), true, &|i| i.to_string()).unwrap();
        assert!((solids.moved(1).y - 1.325).abs() < 1e-3, "{:?}", solids.moved(1));
    }

    /// The gap beside a wall is the wall's, not the floor's; and one that is
    /// no number is refused.
    #[test]
    fn the_gap_is_to_the_wall() {
        let chest = |p: Value| put_last(room(json!({ "type": "box", "name": "chest", "size": [0.9, 0.8, 0.4], "position": [0, 1, -1] })), p);
        is(chest(json!({ "on": "floor", "against": "right wall", "gap": 0.05 })), [2.0, 0.4, -1.0]);
        is(chest(json!({ "on": "floor", "gap": 0.05 })), [0.0, 0.45, -1.0]);
        assert!(chest(json!({ "on": "floor", "gap": "0.05" })).unwrap_err().contains("a number of metres"));
    }

    /// The foot of a thin slanted leg, which rays a hand apart pass by.
    #[test]
    fn on_thin_slanted_legs() {
        for (r, tilt) in [(0.01, 12.0f64), (0.005, 12.0), (0.015, 25.0), (0.01, 3.0)] {
            let easel = json!({ "type": "union", "name": "easel", "position": [0, 2, 0], "children": [{ "type": "box", "size": [0.8, 0.03, 0.8], "position": [0, 1.2, 0] }, { "type": "union", "rotation": [0, 0, tilt], "children": [{ "type": "cylinder", "radius": r, "height": 1, "position": [0.2, 0.5, 0.0] }] }] });
            is(put_last(json!([{ "type": "plane", "name": "ground" }, easel]), json!({ "on": true })), [0.0, -(0.2 - r) * tilt.to_radians().sin(), 0.0]);
        }
    }

    /// Over many things it comes down on the highest, a thin one, whichever
    /// of them that is; and when the time is up first, that is said.
    #[test]
    fn a_roof_over_many() {
        let mut l: Vec<Value> = (0..400).map(|i| json!({ "type": "union", "position": [(i % 20) as f64 - 9.5, 0, (i / 20) as f64 - 9.5], "children": [{ "type": "box", "size": [0.3, 2, 0.3] }, { "type": "cylinder", "radius": 0.01, "height": 2, "position": [0.07, if i == 233 { 1.5 } else { 1.0 + (i % 7) as f64 * 0.05 }, 0.03] }] })).collect();
        l.push(json!({ "type": "box", "name": "roof", "size": [22, 0.2, 22], "position": [0, 30, 0] }));
        is(put_last(json!(l), json!({ "on": true })), [0.0, 2.6, 0.0]);
        let s = Scene::from_value(&json!({ "objects": l }), &mut TerrainCache::default()).unwrap();
        let mut solids = Solids::new(&s, l.len());
        solids.until = Some(std::time::Instant::now());
        let p = read(&json!({ "on": true }), &mut |_| Err("".into())).unwrap();
        let t = std::time::Instant::now();
        assert!(!put(&mut solids, 400, &p, true, &|i| i.to_string()).unwrap(), "it was measured in no time");
        assert!(t.elapsed().as_millis() < 200, "{:?}", t.elapsed());
        assert!((20.0..=30.0).contains(&(30.0 + solids.moved(400).y)) || solids.moved(400).y < 0.0);
    }

    fn room(last: Value) -> Value {
        json!([
            { "type": "box", "name": "floor", "size": [5, 0.1, 4], "position": [0, -0.05, 0] },
            { "type": "box", "name": "right wall", "size": [0.1, 2.7, 4], "position": [2.55, 1.35, 0] },
            { "type": "box", "name": "ceiling", "size": [5, 0.1, 4], "position": [0, 2.75, 0] },
            { "type": "box", "name": "table", "size": [1.4, 0.74, 0.8], "position": [0.5, 0.37, 0.3] },
            last
        ])
    }

    #[test]
    fn on_under_and_against() {
        let cup = |p: Value| json!({ "type": "cylinder", "name": "cup", "radius": 0.04, "height": 0.1, "position": p });
        let bare = json!({ "type": "cylinder", "name": "cup", "radius": 0.04, "height": 0.1 });
        // on the table where it is given a place, in its middle where not
        is(put_last(room(cup(json!([0.2, 0, 0.1]))), json!({ "on": "table" })), [0.2, 0.79, 0.1]);
        is(put_last(room(bare.clone()), json!({ "on": "table" })), [0.5, 0.79, 0.3]);
        // on what is below; from under the table that is the floor
        is(put_last(room(cup(json!([0.2, 2, 0.1]))), json!({ "on": true })), [0.2, 0.79, 0.1]);
        is(put_last(room(cup(json!([-1, 1, -1]))), json!({ "on": true })), [-1.0, 0.05, -1.0]);
        is(put_last(room(cup(json!([0, 1, 0]))), json!({ "under": "ceiling", "gap": 0.5 })), [0.0, 2.15, 0.0]);
        // against the wall from inside the room, standing on the floor
        is(put_last(room(cup(json!([1.5, 0.5, 1]))), json!({ "against": "right wall", "on": "floor" })), [2.46, 0.05, 1.0]);
        // beside the table: on its left, with a gap; on the side it is nearest to
        is(put_last(room(cup(json!([0, 0.05, 0.3]))), json!({ "against": "table", "side": "left", "gap": 0.1 })), [-0.34, 0.05, 0.3]);
        is(put_last(room(cup(json!([0.6, 0.05, 1.5]))), json!({ "against": "table" })), [0.6, 0.05, 0.74]);
    }

    /// In a room of one piece the left side is reached from within; and a
    /// shelf's own boards are stood on from right above them.
    #[test]
    fn inside_one_piece() {
        let room = |last: Value| {
            json!([
                { "type": "difference", "name": "room", "children": [{ "type": "box", "size": [5, 3, 4] }, { "type": "box", "size": [4.8, 2.8, 3.8] }] },
                last
            ])
        };
        let chest = json!({ "type": "box", "name": "chest", "size": [0.6, 0.5, 0.4], "position": [0.3, 0, 0.2] });
        is(put_last(room(chest.clone()), json!({ "against": "room", "side": "left", "on": true })), [-2.1, -1.15, 0.2]);
        is(put_last(room(chest), json!({ "against": "room", "side": "back" })), [0.3, 0.0, -1.7]);
    }

    #[test]
    fn what_cannot_be_placed_is_told() {
        let cup = |p: Value| room(json!({ "type": "sphere", "name": "cup", "radius": 0.05, "position": p }));
        let e = put_last(cup(json!([3, 1, 0])), json!({ "on": "table" })).unwrap_err();
        assert!(e.contains("not above table") && e.contains("x 2.95 to 3.05, the other -0.20 to 1.20"), "{e}");
        assert!(put_last(cup(json!([0, 1, 0])), json!({ "on": "tabel" })).unwrap_err().contains("no such object"));
        assert!(put_last(cup(json!([0, 1, 0])), json!({ "onto": "table" })).unwrap_err().contains("place has no 'onto'"));
        assert!(put_last(cup(json!([0, 1, 0])), json!({ "against": "table", "side": "top" })).unwrap_err().contains("\"left\" (-x)"));
        assert!(put_last(cup(json!([0, 1, 0])), json!("table")).is_err());
        assert!(put_last(cup(json!([0, 1, 0])), json!({})).is_err());
        assert!(put_last(cup(json!([9, 1, 0])), json!({ "on": true })).unwrap_err().contains("nothing below"));
        assert!(put_last(json!([{ "type": "box", "name": "a" }, { "type": "plane", "name": "b" }]), json!({ "on": "a" })).unwrap_err().contains("no end"));
    }
}

//! Where an assistant puts things over the control socket: "on the table",
//! "against the back wall", "under the ceiling", in place of heights and
//! half sizes it would have to work out (and gets wrong by the thickness of
//! a board). An object goes as far as it can until its surface meets the
//! other's (solid.rs): nothing falls, nothing else moves.

use super::doc;
use super::solid::{DOWN, Other, Solids, UP, Way};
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
pub fn read(v: &Value, find: &dyn Fn(&Value) -> Result<usize, String>) -> Result<Place, String> {
    let how = "place is {\"on\": object or true (what is below)} or {\"under\": ...}, and/or {\"against\": object, \"side\": \"left\" / \"right\" / \"front\" / \"back\" of it}, with \"gap\" in metres";
    let Some(o) = v.as_object() else { return Err(how.into()) };
    if let Some(k) = o.keys().find(|k| !KEYS.contains(&k.as_str())) {
        return Err(format!("place has no '{k}': {how}"));
    }
    let to = |k: &str| -> Result<Option<To>, String> {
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
    let p = Place { on: to("on")?, under: to("under")?, against, side, gap: o.get("gap").and_then(Value::as_f64).unwrap_or(0.0) as f32 };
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
/// what it is put to.
pub fn put(s: &mut Solids, a: usize, p: &Place, stood: bool, name: &dyn Fn(usize) -> String) -> Result<(), String> {
    let of = |s: &Solids, i: usize| s.bounds(i).filter(|b| b.is_finite());
    let Some(own) = of(s, a) else { return Err(format!("{}: it has no end, or nothing solid: it cannot be placed", name(a))) };
    if [p.on, p.under].contains(&Some(To::One(a))) || p.against == Some(a) {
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
        let but = [a];
        let other = match to {
            To::Any => Other::AllBut(&but),
            To::One(b) => Other::One(b),
        };
        let Some(w) = s.sweep(a, other, way) else {
            return Err(match to {
                To::Any => format!("{}: nothing {} it from where it stands", name(a), if way == DOWN { "below" } else { "above" }),
                To::One(b) => format!("{}: not {} {} there{}", name(a), if way == DOWN { "above" } else { "below" }, name(b), beside(s, a, b, [0, 2])),
            });
        };
        s.shift(a, way.dir() * (w.travel - p.gap));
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
    Ok(())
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
        let list = objects.as_array().unwrap().clone();
        let (n, a) = (list.len(), list.len() - 1);
        let s = Scene::from_value(&json!({ "objects": objects }), &mut TerrainCache::default()).unwrap();
        assert!(s.problems.is_empty(), "{:?}", s.problems);
        let find = |v: &Value| list.iter().position(|o| o.get("name") == Some(v)).ok_or("no such object".to_string());
        let p = read(&place, &find)?;
        let mut solids = Solids::new(&s, n);
        put(&mut solids, a, &p, list[a].get("position").is_some(), &|i| list[i]["name"].as_str().unwrap_or("it").to_string())?;
        Ok(doc::as_vec3(&moved(&list[a], solids.moved(a))).unwrap())
    }

    fn is(p: Result<[f64; 3], String>, q: [f64; 3]) {
        let p = p.unwrap();
        assert!((0..3).all(|k| (p[k] - q[k]).abs() < 1.5e-3), "{p:?}, not {q:?}");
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

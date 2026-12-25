//! Several nodes at once, and parts of things: where a part stands in the
//! world through all it is in (`stand`), what the handles do to what they
//! have hold of (`Grip`), and every edit of more than one node. An edit is
//! worked out from the list of objects as it is and gives the list as it is
//! to be (`Done`), with what is selected then and where each object went:
//! nothing here touches the document, which takes the whole of it as one
//! undo step (`Doc::put`) or none of it.

use super::doc::{self, Place, Selection};
use super::history::name_of;
use super::schema;
use crate::math::{Mat3, Vec3};
use serde_json::{Map, Value, json};

type V3 = [f64; 3];
type M3 = [[f64; 3]; 3];

const ONE: M3 = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];

fn add(a: V3, b: V3) -> V3 {
    std::array::from_fn(|i| a[i] + b[i])
}

fn sub(a: V3, b: V3) -> V3 {
    std::array::from_fn(|i| a[i] - b[i])
}

fn times(a: V3, k: f64) -> V3 {
    a.map(|v| v * k)
}

fn apply(m: &M3, v: V3) -> V3 {
    std::array::from_fn(|r| (0..3).map(|c| m[r][c] * v[c]).sum())
}

fn mul(a: &M3, b: &M3) -> M3 {
    std::array::from_fn(|r| std::array::from_fn(|c| (0..3).map(|k| a[r][k] * b[k][c]).sum()))
}

fn transpose(m: &M3) -> M3 {
    std::array::from_fn(|r| std::array::from_fn(|c| m[c][r]))
}

/// The rotation of a file's angles, in degrees (Mat3::euler_deg, finer: a
/// group taken apart far from the origin moved its members by what f32 cuts
/// off).
fn euler(a: V3) -> M3 {
    let [(sx, cx), (sy, cy), (sz, cz)] = a.map(|v| v.to_radians().sin_cos());
    let rx = [[1.0, 0.0, 0.0], [0.0, cx, -sx], [0.0, sx, cx]];
    let ry = [[cy, 0.0, sy], [0.0, 1.0, 0.0], [-sy, 0.0, cy]];
    let rz = [[cz, -sz, 0.0], [sz, cz, 0.0], [0.0, 0.0, 1.0]];
    mul(&rz, &mul(&ry, &rx))
}

/// And back (Mat3::to_euler_deg).
fn angles(r: &M3) -> V3 {
    let sb = (-r[2][0]).clamp(-1.0, 1.0);
    let (a, c) = if sb.abs() < 0.999_999 { (r[2][1].atan2(r[2][2]), r[1][0].atan2(r[0][0])) } else { ((-r[1][2]).atan2(r[1][1]), 0.0) };
    [a, sb.asin(), c].map(f64::to_degrees)
}

/// A rotation of the view's arithmetic, square again (turned a little every
/// frame, it is off by what each cut away).
pub fn squared(m: Mat3) -> M3 {
    euler(m.to_euler_deg().map(f64::from))
}

fn round(v: f64, places: i32) -> f64 {
    let k = 10f64.powi(places);
    let r = (v * k).round() / k;
    // (no -0, and what is too large to round stays as it is)
    if r.is_finite() { r + 0.0 } else { v }
}

/// A position as it is written inside something `scale` times its size: to
/// a tenth of a millimetre of the world's or finer.
fn tidy(p: V3, scale: f64) -> V3 {
    let places = (4.0 + scale.max(1e-9).log10().ceil()).clamp(6.0, 12.0) as i32;
    p.map(|v| round(v, places))
}

/// A size to six figures (three decimals, as one object's handle leaves it,
/// are a tenth of a scale of 0.01: several would lose their proportions).
fn figures(v: f64) -> f64 {
    if v == 0.0 || !v.is_finite() { v } else { round(v, 5 - v.abs().log10().floor() as i32) }
}

/// Where the nodes inside something stand: a place `p` of theirs is at
/// `r (p s) + t` in the world.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Frame {
    t: V3,
    r: M3,
    s: f64,
}

impl Frame {
    pub const WORLD: Frame = Frame { t: [0.0; 3], r: ONE, s: 1.0 };

    /// The frame inside a node of this one that stands so.
    fn within(&self, (t, r, s): (V3, M3, f64)) -> Frame {
        Frame { t: self.out(t), r: mul(&self.r, &r), s: self.s * s }
    }

    fn out(&self, p: V3) -> V3 {
        add(self.t, apply(&self.r, times(p, self.s)))
    }

    /// A way in the world, as one inside.
    fn along(&self, d: V3) -> V3 {
        times(apply(&transpose(&self.r), d), 1.0 / self.s)
    }

    fn inside(&self, p: V3) -> V3 {
        self.along(sub(p, self.t))
    }

    fn usable(&self) -> bool {
        self.s > 0.0 && self.s.is_finite() && self.t.iter().chain(self.r.iter().flatten()).all(|v| v.is_finite())
    }

    // as the view's arithmetic has it
    pub fn point(&self, p: Vec3) -> Vec3 {
        vec(self.out(p.to_array().map(f64::from)))
    }
    pub fn turned(&self) -> Mat3 {
        Mat3 { m: self.r.map(vec) }
    }
    pub fn scale(&self) -> f32 {
        self.s as f32
    }
}

/// The position `p` (of the view's arithmetic) as a drag writes it for a
/// node inside something `scale` times its size: to a millimetre of the
/// world's.
pub fn millimetre(p: Vec3, scale: f32) -> Value {
    let places = (3.0 + scale.max(1.0).log10().ceil()) as i32;
    json!(p.to_array().map(|v| round(v as f64, places)))
}

fn vec(a: V3) -> Vec3 {
    Vec3::new(a[0] as f32, a[1] as f32, a[2] as f32)
}

/// A node's own position, rotation and scale.
fn pose(n: &Value) -> (V3, M3, f64) {
    let v = |key: &str| n.get(key).and_then(doc::as_vec3);
    (v("position").unwrap_or([0.0; 3]), v("rotation").map_or(ONE, euler), n.get("scale").and_then(Value::as_f64).unwrap_or(1.0))
}

fn type_of(n: &Value) -> &str {
    n.get("type").and_then(Value::as_str).unwrap_or("")
}

pub fn node<'a>(objects: &'a [Value], at: &Place) -> Option<&'a Value> {
    at.1.iter().try_fold(objects.get(at.0)?, |n, &k| doc::child(n, k))
}

/// Why a part has no handles.
#[derive(Clone, Debug, PartialEq)]
pub enum Fixed {
    /// it is in a node of this type, which bends the space it stands in: what
    /// a straight handle would do to it is no move, turn or resizing
    Bent(String),
    /// it is what an emitter sends out: every copy starts at the nozzle
    SentOut,
}

/// The frame a part stands in, and what it is in that shows it more than
/// once (`repeat`, `mirror`): the others go with the one that is moved.
#[derive(Clone, Debug, PartialEq)]
pub struct Stand {
    pub frame: Frame,
    pub copies: Option<&'static str>,
}

/// Where the node at `at` stands, through all it is in. In a `repeat` the
/// copies are the same part a period apart, and a handle works on each alike:
/// the one nearest the point `near` of the world (where it was clicked), else
/// the middle one. In a `mirror` it is the part itself, not its image.
pub fn stand(objects: &[Value], at: &Place, near: Option<Vec3>) -> Option<Result<Stand, Fixed>> {
    let mut n = objects.get(at.0)?;
    let mut s = Stand { frame: Frame::WORLD, copies: None };
    let mut fixed = None;
    for &k in &at.1 {
        s.frame = s.frame.within(pose(n));
        match type_of(n) {
            ty @ ("twist" | "bend") => fixed = fixed.or(Some(Fixed::Bent(ty.to_string()))),
            "emitter" => fixed = fixed.or(Some(Fixed::SentOut)),
            "mirror" => s.copies = Some("mirror"),
            "repeat" => {
                s.copies = Some("repeat");
                let period = n.get("period").and_then(doc::as_vec3).unwrap_or([0.0; 3]);
                let count = n.get("count").and_then(doc::as_vec3);
                if let Some(p) = near.filter(|_| s.frame.usable()) {
                    let p = s.frame.inside(p.to_array().map(f64::from));
                    let cell = std::array::from_fn(|i| {
                        let most = count.map_or(f64::INFINITY, |c| c[i].abs());
                        let k = if period[i] == 0.0 { 0.0 } else { (p[i] / period[i]).round().clamp(-most, most) };
                        if k.is_finite() { k * period[i] } else { 0.0 }
                    });
                    s.frame.t = s.frame.out(cell);
                }
            }
            _ => {}
        }
        n = doc::child(n, k)?;
    }
    if let Some(f) = fixed {
        return Some(Err(f));
    }
    s.frame.usable().then_some(Ok(s))
}

/// The node at `at` with the modifiers it is in, the outermost of them: that
/// is one shape in the list of objects, and one thing to move out of a twist,
/// to delete, to copy, to hide.
pub fn shape_of(objects: &[Value], at: &Place) -> Place {
    let modifier = |at: &Place| node(objects, at).is_some_and(|n| n.get("child").is_some() && schema::shape(type_of(n)).is_some_and(|s| s.category == "Modify"));
    let mut at = at.clone();
    while let (Some(up), _) = parent(&at)
        && modifier(&up)
    {
        at = up;
    }
    at
}

/// What the handles take for the node at `at`, and where that stands: the
/// node; or, where it is what a twist or a bend is made of, all of that (a
/// twisted column is moved with its twist). None: the ground, which has no
/// handles.
pub fn grabbed(objects: &[Value], at: &Place, near: Option<Vec3>) -> Option<Result<(Place, Stand), Fixed>> {
    if !movable(objects, at) {
        return None;
    }
    let bent = match stand(objects, at, near)? {
        Ok(s) => return Some(Ok((at.clone(), s))),
        Err(f) => f,
    };
    let shape = shape_of(objects, at);
    match (bent, stand(objects, &shape, near)?) {
        (Fixed::Bent(_), Ok(s)) => Some(Ok((shape, s))),
        (why, _) => Some(Err(why)),
    }
}

/// The whole object the node at `at` is or is part of: the object of the
/// list, or the member of a group (which is an object too).
pub fn whole(objects: &[Value], at: &Place) -> Place {
    let mut depth = 0;
    let mut n = objects.get(at.0);
    while depth < at.1.len() && n.is_some_and(|n| type_of(n) == "group") {
        n = n.and_then(|n| doc::child(n, at.1[depth]));
        depth += 1;
    }
    (at.0, at.1[..depth].to_vec())
}

/// Whether the handles take the node at `at`: not the ground of a scene (a
/// plane, a terrain or a sea as an object; a plane cutting a shape is a part).
pub fn movable(objects: &[Value], at: &Place) -> bool {
    node(objects, at).is_some_and(|n| n.is_object() && !(matches!(type_of(n), "terrain" | "water" | "plane") && whole(objects, at) == *at))
}

/// `places` in the order they stand in the document, each once, without
/// those inside another of them (they go where that goes).
pub fn roots(mut places: Vec<Place>) -> Vec<Place> {
    places.sort();
    let mut out: Vec<Place> = Vec::with_capacity(places.len());
    for p in places {
        if !out.last().is_some_and(|q| q.0 == p.0 && p.1.starts_with(&q.1)) {
            out.push(p);
        }
    }
    out
}

/// What `places` are called together: "lamp", "3 objects", "2 parts",
/// "2 objects and 1 part" (a member of a group is an object, and so is what
/// an object's modifiers are on).
pub fn said(objects: &[Value], places: &[Place]) -> String {
    if let [one] = places {
        return node(objects, one).map_or("an object".into(), name_of);
    }
    let whole = places.iter().filter(|p| whole(objects, p) == shape_of(objects, p)).count();
    let count = |n: usize, what: &str| (n > 0).then(|| format!("{n} {what}{}", if n == 1 { "" } else { "s" }));
    let both = [count(whole, "object"), count(places.len() - whole, "part")];
    both.into_iter().flatten().collect::<Vec<_>>().join(" and ")
}

/// What is selected after a Shift + click in the view on the node at `hit`:
/// that added, or taken away when it is there already. A view shows whole
/// things, so it is whole objects that are gathered (a click on a tree takes
/// the tree, not the leaf under the pointer; a part picked before becomes its
/// object), except while all of them are parts of the one that is clicked:
/// then it is another part of it. (The list of objects takes any row.)
pub fn gathered(objects: &[Value], sel: &Selection, hit: Place) -> Selection {
    let places = sel.places();
    if places.is_empty() {
        return Selection::of(vec![hit]);
    }
    let of = whole(objects, &hit);
    if places.iter().all(|p| *p != of && whole(objects, p) == of) {
        return sel.toggled(hit);
    }
    Selection::of(places.iter().map(|p| whole(objects, p)).collect()).toggled(of)
}

/// An edit of the list of objects, worked out.
#[derive(Clone, Debug)]
pub struct Done {
    /// what its undo step is called
    pub name: String,
    pub objects: Vec<Value>,
    pub sel: Selection,
    /// where each object of before is now (none: in no list of its own)
    pub from: Vec<Option<usize>>,
    /// how many of the selection it left as they were
    pub left: usize,
}

/// The keys a list being worked on carries: which object of before a node
/// was, and that it is to be selected. (A path changes with every node put in
/// or taken out before it; a mark goes where its node goes.) No scene file
/// can have them: a node with a key that is not known does not compile.
const WAS: &str = "\u{0}was";
const PICKED: &str = "\u{0}picked";

struct Work {
    objs: Vec<Value>,
    count: usize,
}

impl Work {
    fn new(objects: &[Value]) -> Work {
        let mut objs = objects.to_vec();
        for (i, o) in objs.iter_mut().enumerate() {
            if let Some(o) = o.as_object_mut() {
                o.insert(WAS.into(), json!(i));
            }
        }
        Work { count: objs.len(), objs }
    }

    /// The list that `parent` is the owner of (none: the scene's own).
    fn list(&mut self, parent: &Option<Place>) -> Option<&mut Vec<Value>> {
        match parent {
            None => Some(&mut self.objs),
            Some((top, sub)) => sub.iter().try_fold(self.objs.get_mut(*top)?, |n, &k| doc::child_mut(n, k))?.get_mut("children")?.as_array_mut(),
        }
    }

    fn node(&mut self, at: &Place) -> Option<&mut Map<String, Value>> {
        at.1.iter().try_fold(self.objs.get_mut(at.0)?, |n, &k| doc::child_mut(n, k))?.as_object_mut()
    }

    fn done(mut self, name: String, left: usize) -> Done {
        fn walk(n: &mut Value, at: &mut Place, picked: &mut Vec<Place>) {
            if let Some(o) = n.as_object_mut() {
                o.shift_remove(WAS);
                if o.shift_remove(PICKED).is_some() {
                    picked.push(at.clone());
                }
            }
            let mut k = 0;
            while let Some(c) = doc::child_mut(n, k) {
                at.1.push(k);
                walk(c, at, picked);
                at.1.pop();
                k += 1;
            }
        }
        let (mut from, mut picked) = (vec![None; self.count], Vec::new());
        for (i, o) in self.objs.iter_mut().enumerate() {
            if let Some(slot) = o.get(WAS).and_then(Value::as_u64).and_then(|was| from.get_mut(was as usize)) {
                *slot = Some(i);
            }
            walk(o, &mut (i, Vec::new()), &mut picked);
        }
        Done { name, objects: self.objs, sel: Selection::of(picked), from, left }
    }
}

fn pick(n: &mut Value) {
    if let Some(o) = n.as_object_mut() {
        o.insert(PICKED.into(), Value::Bool(true));
    }
}

/// What the node at `at` is in the list of, and its place there.
fn parent(at: &Place) -> (Option<Place>, usize) {
    match at.1.split_last() {
        None => (None, at.0),
        Some((&k, up)) => (Some((at.0, up.to_vec())), k),
    }
}

/// `places` by the list they stand in: that list's owner and their places in
/// it, the lists that come last in the document first, so that what is put
/// into one or taken out does not move the next.
fn by_list(places: &[Place]) -> Vec<(Option<Place>, Vec<usize>)> {
    let mut lists: Vec<(Option<Place>, Vec<usize>)> = Vec::new();
    for at in places {
        let (up, k) = parent(at);
        match lists.iter_mut().find(|l| l.0 == up) {
            Some(l) => l.1.push(k),
            None => lists.push((up, vec![k])),
        }
    }
    lists.sort_by_key(|(up, ks)| {
        let k = ks.iter().max().copied().unwrap_or(0);
        std::cmp::Reverse(up.as_ref().map_or((k, vec![]), |(top, sub)| (*top, [sub.as_slice(), &[k]].concat())))
    });
    lists
}

/// Those of `places` that are there, each with the modifiers it is in, and
/// without what is inside another.
fn there(objects: &[Value], places: &[Place]) -> Vec<Place> {
    roots(places.iter().filter(|p| node(objects, p).is_some()).map(|p| shape_of(objects, p)).collect())
}

/// Takes them out. A combinator keeps one part at least, and a modifier or
/// an emitter its only one: those stay. None: nothing would go.
pub fn delete(objects: &[Value], places: &[Place]) -> Option<Done> {
    let roots = there(objects, places);
    let mut work = Work::new(objects);
    let (mut gone, mut owners) = (Vec::new(), Vec::new());
    for at in roots.iter().rev() {
        let (up, k) = parent(at);
        let Some(list) = work.list(&up) else { continue };
        if up.is_some() && list.len() <= 1 {
            continue;
        }
        list.remove(k);
        gone.push(at.clone());
        owners.push(up);
    }
    if gone.is_empty() {
        return None;
    }
    // (parts of one thing: that is selected next, as when one goes)
    owners.dedup();
    if let [Some(up)] = &owners[..]
        && let Some(n) = work.node(up)
    {
        n.insert(PICKED.into(), Value::Bool(true));
    }
    let left = roots.len() - gone.len();
    gone.reverse();
    Some(work.done(format!("delete {}", said(objects, &gone)), left))
}

/// A copy's name: `n` of them made, this the `k`th.
fn rename(n: &mut Value, k: Option<usize>) {
    if let Some(Value::String(name)) = n.get("name").cloned() {
        n["name"] = Value::String(k.map_or_else(|| format!("{name} copy"), |k| format!("{name} {}", k + 1)));
    }
}

/// Moves the node `n`, which stands in `frame`, by `d` in the world.
fn shift(n: &mut Value, frame: &Frame, d: V3) {
    let p = add(pose(n).0, frame.along(d));
    if let Some(o) = n.as_object_mut() {
        o.insert("position".into(), json!(tidy(p, frame.s)));
    }
}

/// The frame of the node at `at` (inside a twist or a bend, as if it were
/// straight).
pub fn frame_of(objects: &[Value], at: &Place) -> Frame {
    let mut frame = Frame::WORLD;
    let mut n = objects.get(at.0);
    for &k in &at.1 {
        let Some(m) = n else { break };
        frame = frame.within(pose(m));
        n = doc::child(m, k);
    }
    if frame.usable() { frame } else { Frame::WORLD }
}

/// `times` copies of them, each `by` (in the world) further than the one
/// before, after the last of them in the list they are in. Selected then: the
/// copies, or with `row` what was copied too.
fn copies(objects: &[Value], places: &[Place], times_: usize, by: V3, row: bool) -> Option<Done> {
    let roots = there(objects, places);
    let mut work = Work::new(objects);
    let mut made = Vec::new();
    for (up, ks) in by_list(&roots) {
        let at = |k: usize| up.as_ref().map_or((k, vec![]), |(top, sub)| (*top, [sub.as_slice(), &[k]].concat()));
        // (an only child, a modifier's or what an emitter sends out, stands
        // in no list)
        let Some(list) = work.list(&up) else { continue };
        let mut new = Vec::new();
        for i in 1..=times_ {
            for &k in &ks {
                let mut copy = list[k].clone();
                if let Some(o) = copy.as_object_mut() {
                    o.shift_remove(WAS);
                }
                shift(&mut copy, &frame_of(objects, &at(k)), times(by, i as f64));
                rename(&mut copy, row.then_some(i));
                pick(&mut copy);
                new.push(copy);
            }
        }
        if row {
            ks.iter().for_each(|&k| pick(&mut list[k]));
        }
        made.extend(ks.iter().map(|&k| at(k)));
        let after = ks.iter().max().map_or(list.len(), |k| k + 1);
        list.splice(after..after, new);
    }
    if made.is_empty() {
        return None;
    }
    made.sort();
    let what = said(objects, &made);
    let name = if row { format!("repeat {what} {times_} times") } else { format!("duplicate {what}") };
    Some(work.done(name, roots.len() - made.len()))
}

/// A copy of each, `by` beside it; the copies are selected.
pub fn duplicate(objects: &[Value], places: &[Place], by: V3) -> Option<Done> {
    copies(objects, places, 1, by, false)
}

/// The most copies `repeat` makes of one thing, and of all together.
const MOST_COPIES: usize = 500;
pub const MOST_MADE: usize = 2000;

/// How many copies of each of `n` things `repeat` makes at most. (Five
/// hundred of each of all the objects of a large scene were 800 000.)
pub fn most_copies(n: usize) -> usize {
    (MOST_MADE / n.max(1)).clamp(1, MOST_COPIES)
}

/// A row of them: `times` copies, each `by` further than the last.
pub fn repeat(objects: &[Value], places: &[Place], times: usize, by: V3) -> Option<Done> {
    copies(objects, places, times.clamp(1, most_copies(there(objects, places).len())), by, true)
}

/// What a node has from what it is in, where it has none of its own.
const HANDED_DOWN: [&str; 4] = ["material", "shadow", "friction", "bounce"];

/// Writes where `n` stands. What was not written and is as if it were not
/// there stays so.
fn put_pose(n: &mut Value, (t, r, s): (V3, M3, f64), scale: f64) {
    let Some(o) = n.as_object_mut() else { return };
    let mut set = |key: &str, v: Value, plain: bool| {
        if !plain || o.contains_key(key) {
            o.insert(key.into(), v);
        }
    };
    set("position", json!(tidy(t, scale)), t == [0.0; 3]);
    let a = angles(&r).map(|v| round(v, 4));
    set("rotation", json!(a), a == [0.0; 3]);
    set("scale", json!(figures(s)), figures(s) == 1.0);
}

/// The node `n` put where it stands inside a node that stands so: what is
/// not turned and not resized keeps its numbers.
fn placed_by(n: &mut Value, (t, r, s): (V3, M3, f64)) {
    let (mt, mr, ms) = pose(n);
    let at = add(t, apply(&r, times(mt, s)));
    if r == ONE && s == 1.0 {
        if t != [0.0; 3]
            && let Some(o) = n.as_object_mut()
        {
            o.insert("position".into(), json!(tidy(at, 1.0)));
        }
        return;
    }
    put_pose(n, (at, mul(&r, &mr), s * ms), 1.0);
}

/// Copies of them to stand on their own, each where it is seen: a part has
/// the place, the material and so on that it had through what it was in.
pub fn on_their_own(objects: &[Value], places: &[Place]) -> Vec<Value> {
    let mut out = Vec::new();
    for at in there(objects, places) {
        let Some(mut n) = node(objects, &at).cloned() else { continue };
        if !at.1.is_empty() && !matches!(stand(objects, &at, None), Some(Err(_)) | None) {
            let f = frame_of(objects, &at);
            placed_by(&mut n, (f.t, f.r, f.s));
            // (the nearest that has one)
            for depth in (0..at.1.len()).rev() {
                hand_down(node(objects, &(at.0, at.1[..depth].to_vec())), &mut n, &HANDED_DOWN);
            }
        }
        out.push(n);
    }
    out
}

fn hand_down(from: Option<&Value>, to: &mut Value, keys: &[&str]) {
    if let (Some(from), Some(o)) = (from, to.as_object_mut()) {
        for &key in keys {
            if let Some(v) = from.get(key)
                && !o.contains_key(key)
            {
                o.insert(key.into(), v.clone());
            }
        }
    }
}

/// Changes the nodes at `places` where they are.
fn each(objects: &[Value], places: &[Place], name: String, left: usize, sel: &Selection, change: impl Fn(&mut Map<String, Value>)) -> Done {
    let mut objs = objects.to_vec();
    for at in places {
        if let Some(o) = objs.get_mut(at.0).and_then(|n| at.1.iter().try_fold(n, |n, &k| doc::child_mut(n, k))).and_then(Value::as_object_mut) {
            change(o);
        }
    }
    Done { name, from: (0..objs.len()).map(Some).collect(), objects: objs, sel: sel.clone(), left }
}

/// Gives each of them `material` (a definition, or a scene material's name;
/// none: they have none of their own any more). A part and what it is in,
/// both selected, both take it.
pub fn material(objects: &[Value], sel: &Selection, material: Option<&Value>) -> Option<Done> {
    let places: Vec<Place> = sel.places().into_iter().filter(|p| node(objects, p).is_some()).collect();
    if places.is_empty() {
        return None;
    }
    let name = format!("material of {}", said(objects, &places));
    Some(each(objects, &places, name, 0, sel, |o| {
        // (an emitter's nozzle keeps its colour: what it sends out takes it)
        let o = if o.get("type").and_then(Value::as_str) == Some("emitter") {
            let e = o.entry("emit").or_insert_with(|| json!({ "type": "sphere", "radius": 0.12 }));
            let Some(e) = e.as_object_mut() else { return };
            e
        } else {
            o
        };
        match material {
            Some(m) => _ = o.insert("material".into(), m.clone()),
            None => _ = o.shift_remove("material"),
        }
    }))
}

/// The nodes that hide or show with each of `places`: a shape with its
/// modifiers (the outermost of them), each once. What an emitter sends out
/// hides with the emitter only.
fn hiding(objects: &[Value], places: &[Place]) -> Vec<Place> {
    let mut out: Vec<Place> = Vec::new();
    for at in places.iter().filter(|p| node(objects, p).is_some()) {
        let at = shape_of(objects, at);
        if parent(&at).0.is_some_and(|up| node(objects, &up).is_none_or(|n| !n.get("children").is_some_and(Value::is_array))) {
            continue;
        }
        out.push(at);
    }
    out.sort();
    out.dedup();
    out
}

fn is(n: Option<&Value>, key: &str) -> bool {
    n.and_then(|n| n.get(key)).and_then(Value::as_bool).unwrap_or(false)
}

/// Whether the node at `at` is held in place: locked itself, or something
/// it is in is.
pub fn held(objects: &[Value], at: &Place) -> bool {
    (0..=at.1.len()).any(|k| is(node(objects, &(at.0, at.1[..k].to_vec())), "locked"))
}

/// Every object of the list that shows. (Hidden with the rest and shown
/// again, those that were hidden before would show too.)
pub fn all(objects: &[Value]) -> Vec<Place> {
    (0..objects.len()).filter(|&i| !is(objects.get(i), "disabled")).map(|i| (i, vec![])).collect()
}

/// Whether every one of them is hidden, so that they are to be shown.
pub fn all_hidden(objects: &[Value], places: &[Place]) -> bool {
    let of = hiding(objects, places);
    !of.is_empty() && of.iter().all(|p| is(node(objects, p), "disabled"))
}

/// Hides them; shows them, when all of them are hidden.
pub fn hide(objects: &[Value], sel: &Selection) -> Option<Done> {
    let places = sel.places();
    let of = hiding(objects, &places);
    if of.is_empty() {
        return None;
    }
    let show = all_hidden(objects, &places);
    // (named by what is selected: a shape in a modifier by its own name)
    let what = said(objects, if of.len() == 1 && places.len() == 1 { &places } else { &of });
    Some(each(objects, &of, format!("{} {what}", if show { "show" } else { "hide" }), 0, sel, |o| {
        if show {
            o.shift_remove("disabled");
        } else {
            o.insert("disabled".into(), Value::Bool(true));
        }
    }))
}

/// The objects of the list that `places` are, or are part of, and that can
/// be locked (the ground always is).
fn lockable(objects: &[Value], places: &[Place]) -> Vec<Place> {
    let mut tops: Vec<Place> = places.iter().map(|p| (p.0, vec![])).filter(|p| movable(objects, p)).collect();
    tops.sort();
    tops.dedup();
    tops
}

pub fn all_locked(objects: &[Value], places: &[Place]) -> bool {
    let of = lockable(objects, places);
    !of.is_empty() && of.iter().all(|p| is(node(objects, p), "locked"))
}

/// Locks the objects they are or are part of; unlocks them, when all are.
pub fn lock(objects: &[Value], sel: &Selection) -> Option<Done> {
    let of = lockable(objects, &sel.places());
    if of.is_empty() {
        return None;
    }
    let free = all_locked(objects, &of);
    Some(each(objects, &of, format!("{} {}", if free { "unlock" } else { "lock" }, said(objects, &of)), 0, sel, |o| {
        if free {
            o.shift_remove("locked");
        } else {
            o.insert("locked".into(), Value::Bool(true));
        }
    }))
}

/// Puts them into one new group, which stands at the middle of their
/// positions and takes the first one's place in the list. They are whole
/// objects of one list: the scene's, or one group's members.
pub fn group(objects: &[Value], places: &[Place]) -> Result<Done, String> {
    let roots = there(objects, places);
    if roots.is_empty() {
        return Err("select what is to go into the group first".into());
    }
    if let Some(p) = roots.iter().find(|p| whole(objects, p) != **p) {
        let of = whole(objects, p);
        return Err(format!("a group holds whole objects, and {} is a part of {} (↑ Parent selects that)", said(objects, std::slice::from_ref(p)), said(objects, &[of])));
    }
    let lists = by_list(&roots);
    let [(up, ks)] = &lists[..] else {
        return Err("they are in different groups: only objects of the same list go into one group (Out of group takes one out first)".into());
    };
    if roots.iter().any(|p| node(objects, p).is_some_and(|n| type_of(n) == "emitter")) {
        return Err("an emitter stays an object of its own: it cannot go into a group".into());
    }
    let members = || roots.iter().filter_map(|p| node(objects, p));
    // (the ground, a plane under two crates, does not say where the middle is)
    let standing: Vec<V3> = roots.iter().filter(|p| movable(objects, p)).filter_map(|p| node(objects, p)).map(|n| pose(n).0).collect();
    let middle = middle(&if standing.is_empty() { members().map(|n| pose(n).0).collect() } else { standing }).map(|v| round(v, 3));
    let mut g = Map::new();
    g.insert("type".into(), json!("group"));
    g.insert("position".into(), json!(middle));
    // (what is held in place is not to fall with the others, and what floats
    // on its own floats together)
    if members().any(|n| is(Some(n), "locked")) {
        g.insert("locked".into(), Value::Bool(true));
    }
    if members().all(|n| n.get("gravity").and_then(Value::as_bool) == Some(false)) {
        g.insert("gravity".into(), Value::Bool(false));
    }
    let mut work = Work::new(objects);
    let list = work.list(up).ok_or("there is no such list")?;
    let mut inside: Vec<Value> = ks.iter().rev().map(|&k| list.remove(k)).collect();
    inside.reverse();
    for m in &mut inside {
        placed_by(m, (middle.map(|v| -v), ONE, 1.0));
    }
    g.insert("children".into(), Value::Array(inside));
    let mut g = Value::Object(g);
    pick(&mut g);
    list.insert(ks[0], g);
    Ok(work.done(format!("group {}", said(objects, &roots)), 0))
}

/// Takes the groups among them apart: each group's members stand where they
/// stood, in its place in the list, with what they had from it. None: no
/// group is among them.
pub fn ungroup(objects: &[Value], places: &[Place]) -> Option<Done> {
    let roots = there(objects, places);
    let groups: Vec<Place> = roots.iter().filter(|p| node(objects, p).is_some_and(|n| type_of(n) == "group" && n.get("children").is_some_and(Value::is_array))).cloned().collect();
    if groups.is_empty() {
        return None;
    }
    let mut work = Work::new(objects);
    for at in groups.iter().rev() {
        let (up, k) = parent(at);
        let Some(list) = work.list(&up) else { continue };
        let g = list.remove(k);
        let mut members = g.get("children").and_then(Value::as_array).cloned().unwrap_or_default();
        let mut keys = [&HANDED_DOWN[..], &["disabled"]].concat();
        // (a group held in place holds them, unless it was for the sake of
        // one that is held itself)
        if !members.iter().any(|m| is(Some(m), "locked")) {
            keys.push("locked");
        }
        if g.get("gravity").and_then(Value::as_bool) == Some(false) {
            keys.push("gravity");
        }
        for m in &mut members {
            placed_by(m, pose(&g));
            hand_down(Some(&g), m, &keys);
            pick(m);
        }
        list.splice(k..k, members);
    }
    Some(work.done(format!("take {} apart", if groups.len() == 1 { said(objects, &groups) } else { format!("{} groups", groups.len()) }), roots.len() - groups.len()))
}

/// Moves each of `moves` by its own way in the world. None: none moves.
pub fn moved(objects: &[Value], sel: &Selection, moves: &[(Place, V3)], name: String) -> Option<Done> {
    let moves: Vec<(Place, V3)> = moves.iter().filter(|m| m.1.iter().any(|v| v.abs() > 1e-9) && node(objects, &m.0).is_some()).cloned().collect();
    if moves.is_empty() {
        return None;
    }
    let mut done = each(objects, &[], name, 0, sel, |_| {});
    shift_each(&mut done.objects, &moves);
    Some(done)
}

/// Moves each of `moves` (none inside another) by its own way in the world,
/// where they are.
pub fn shift_each(objects: &mut [Value], moves: &[(Place, V3)]) {
    for (at, d) in moves {
        let frame = frame_of(objects, at);
        if let Some(n) = objects.get_mut(at.0).and_then(|n| at.1.iter().try_fold(n, |n, &k| doc::child_mut(n, k))) {
            shift(n, &frame, *d);
        }
    }
}

fn middle(points: &[V3]) -> V3 {
    let sum = points.iter().fold([0.0; 3], |a, b| add(a, *b));
    times(sum, 1.0 / points.len().max(1) as f64)
}

/// How far each of these goes to line up along one axis: `side` below 0 the
/// low ends at the lowest, above 0 the high ends at the highest, 0 the
/// middles at the middle of them all. Each is given as its low and high end.
pub fn line_up(spans: &[(f64, f64)], side: i32) -> Vec<f64> {
    let low = spans.iter().map(|s| s.0).fold(f64::INFINITY, f64::min);
    let high = spans.iter().map(|s| s.1).fold(f64::NEG_INFINITY, f64::max);
    spans
        .iter()
        .map(|(a, b)| match side {
            ..0 => low - a,
            0 => (low + high - a - b) * 0.5,
            _ => high - b,
        })
        .collect()
}

/// How far each goes for the gaps between them to be the same along one
/// axis, the first and the last staying where they are.
pub fn space_out(spans: &[(f64, f64)]) -> Vec<f64> {
    let mut order: Vec<usize> = (0..spans.len()).collect();
    order.sort_by(|&a, &b| (spans[a].0 + spans[a].1).total_cmp(&(spans[b].0 + spans[b].1)));
    let mut by = vec![0.0; spans.len()];
    if let [first, .., last] = order[..]
        && order.len() > 2
    {
        let filled: f64 = order.iter().map(|&i| spans[i].1 - spans[i].0).sum();
        let gap = (spans[last].1 - spans[first].0 - filled) / (order.len() - 1) as f64;
        let mut at = spans[first].0;
        for &i in &order {
            by[i] = at - spans[i].0;
            at += spans[i].1 - spans[i].0 + gap;
        }
        by[last] = 0.0;
    }
    by
}

/// One of what the handles have hold of: where it is, the frame it stands
/// in, its own pose there as it was grabbed, and as it was written.
#[derive(Clone, Debug)]
struct Held {
    at: Place,
    frame: Frame,
    pose: (V3, M3, f64),
    written: [Option<Value>; 3],
}

const POSE: [&str; 3] = ["position", "rotation", "scale"];

/// What the handles have hold of, when that is more than one node.
#[derive(Clone, Debug)]
pub struct Grip {
    held: Vec<Held>,
    /// the middle of their positions: they turn and grow about it
    middle: V3,
    /// the axes the handles are along: of the frame they all stand in, or
    /// the world's
    pub frame: Frame,
    /// how many of the selection the handles leave where they are
    pub left: usize,
}

impl Grip {
    /// `near`: as `stand`'s. None: there is nothing the handles can move.
    pub fn of(objects: &[Value], places: &[Place], near: Option<Vec3>) -> Option<Grip> {
        // (what cannot be moved, once each; a part of what can be goes with it)
        let (mut can, mut cannot) = (Vec::new(), Vec::new());
        for at in roots(places.iter().filter(|p| node(objects, p).is_some()).cloned().collect()) {
            match grabbed(objects, &at, near) {
                Some(Ok((at, _))) => can.push(at),
                _ => cannot.push(at),
            }
        }
        let held: Vec<Held> = roots(can)
            .into_iter()
            .filter_map(|at| {
                let frame = stand(objects, &at, near)?.ok()?.frame;
                let n = node(objects, &at)?;
                Some(Held { frame, pose: pose(n), written: POSE.map(|k| n.get(k).cloned()), at })
            })
            .collect();
        let first = held.first()?.frame;
        let points: Vec<V3> = held.iter().map(|h| h.frame.out(h.pose.0)).collect();
        let frame = if held.iter().all(|h| h.frame == first) { first } else { Frame::WORLD };
        Some(Grip { middle: middle(&points), frame, left: cannot.len(), held })
    }

    pub fn middle(&self) -> Vec3 {
        vec(self.middle)
    }

    /// Where each of them is in the world.
    pub fn points(&self) -> Vec<Vec3> {
        self.held.iter().map(|h| vec(h.frame.out(h.pose.0))).collect()
    }

    /// The objects of the list they are, or are part of.
    pub fn tops(&self) -> std::collections::HashSet<usize> {
        self.held.iter().map(|h| h.at.0).collect()
    }

    /// How far each is moved in the world since `was` was taken of the same,
    /// how far it is turned (degrees), and its size over what that was.
    pub fn since(&self, was: &Grip) -> Option<(Vec3, f32, f32)> {
        let (a, b) = (was.held.first()?, self.held.first()?);
        let turned = mul(&b.pose.1, &transpose(&a.pose.1));
        let angle = ((turned[0][0] + turned[1][1] + turned[2][2] - 1.0) * 0.5).clamp(-1.0, 1.0).acos().to_degrees();
        Some((self.middle() - was.middle(), angle as f32, (b.pose.2 / a.pose.2) as f32))
    }

    /// Their places, to be named by.
    pub fn places(&self) -> Vec<Place> {
        self.held.iter().map(|h| h.at.clone()).collect()
    }

    /// Puts them where they were grabbed but for what `to` makes of each:
    /// its place in the world, how it stands turned there, and its scale.
    /// What stays as it was is written as it was.
    fn write(&self, objects: &mut [Value], to: impl Fn(V3, M3, f64) -> (V3, M3, f64)) {
        for h in &self.held {
            let Some(o) = objects.get_mut(h.at.0).and_then(|n| h.at.1.iter().try_fold(n, |n, &k| doc::child_mut(n, k))).and_then(Value::as_object_mut) else { continue };
            let (p, r, s) = h.pose;
            let was = (h.frame.out(p), mul(&h.frame.r, &r), s);
            let now = to(was.0, was.1, was.2);
            let new = [
                (now.0 != was.0).then(|| json!(tidy(add(p, h.frame.along(sub(now.0, was.0))), h.frame.s))),
                (now.1 != was.1).then(|| json!(angles(&mul(&transpose(&h.frame.r), &now.1)).map(|v| round(v, 4)))),
                (now.2 != was.2).then(|| json!(figures(now.2))),
            ];
            for ((key, new), old) in POSE.iter().zip(new).zip(&h.written) {
                match new.or_else(|| old.clone()) {
                    Some(v) => _ = o.insert(key.to_string(), v),
                    None => _ = o.shift_remove(*key),
                }
            }
        }
    }

    /// Moved by `along` metres (of the world) on the handles' axis `axis`.
    pub fn slide(&self, objects: &mut [Value], axis: usize, along: f64) {
        let e = std::array::from_fn(|i| self.frame.r[i][axis]);
        let d = times(e, along);
        self.write(objects, |p, r, s| (if along == 0.0 { p } else { add(p, d) }, r, s));
    }

    /// Turned by `q` (in the world) about their middle.
    pub fn turn(&self, objects: &mut [Value], q: &M3) {
        if *q == ONE {
            return self.write(objects, |p, r, s| (p, r, s));
        }
        self.write(objects, |p, r, s| (add(self.middle, apply(q, sub(p, self.middle))), mul(q, &r), s));
    }

    /// Resized `f` times about their middle.
    pub fn resize(&self, objects: &mut [Value], f: f64) {
        self.write(objects, |p, r, s| if f == 1.0 { (p, r, s) } else { (add(self.middle, times(sub(p, self.middle), f)), r, s * f) });
    }

    /// The world's direction of the handles' axis `axis`.
    pub fn axis(&self, axis: usize) -> V3 {
        std::array::from_fn(|i| self.frame.r[i][axis])
    }
}

/// Of a list of objects to be pasted, moves those aside that would stand
/// where one of `objects` stands, all of them by the same way, until none
/// stands where another does; they are named copies then. (Each moved on its
/// own, two copied side by side came down one on the other's place.) The
/// others come back where they were: with one of ten copied still there, the
/// nine that were deleted since are put back as they stood.
pub fn aside(nodes: &mut [Value], objects: &[Value]) {
    let taken: Vec<V3> = objects.iter().map(|n| pose(n).0).collect();
    let at: Vec<V3> = nodes.iter().map(|n| pose(n).0).collect();
    let off = |k: i32| [0.6 * k as f64, 0.0, 0.6 * k as f64];
    let same = |a: V3, b: V3| (0..3).all(|i| (a[i] - b[i]).abs() < 1e-4);
    let there = |p: V3| taken.iter().any(|t| same(p, *t));
    let (go, stay): (Vec<usize>, Vec<usize>) = (0..nodes.len()).partition(|&i| there(at[i]));
    let mut by = 1;
    while by < 10_000 && go.iter().map(|&i| add(at[i], off(by))).any(|p| there(p) || stay.iter().any(|&j| same(p, at[j]))) {
        by += 1;
    }
    for i in go {
        shift(&mut nodes[i], &Frame::WORLD, off(by));
        rename(&mut nodes[i], None);
    }
}

#[cfg(test)]
mod tests {
    use super::super::doc::Doc;
    use super::*;
    use crate::settings::Settings;

    /// The rotation by `a` radians about the unit axis `e`.
    fn about(e: V3, a: f64) -> M3 {
        let (s, c) = a.sin_cos();
        let t = 1.0 - c;
        [
            [t * e[0] * e[0] + c, t * e[0] * e[1] - s * e[2], t * e[0] * e[2] + s * e[1]],
            [t * e[0] * e[1] + s * e[2], t * e[1] * e[1] + c, t * e[1] * e[2] - s * e[0]],
            [t * e[0] * e[2] - s * e[1], t * e[1] * e[2] + s * e[0], t * e[2] * e[2] + c],
        ]
    }

    /// Pseudo-random numbers (splitmix64), the same every run.
    struct Dice(u64);

    impl Dice {
        fn next(&mut self) -> u64 {
            self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = self.0;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            z ^ (z >> 31)
        }
        fn below(&mut self, n: usize) -> usize {
            (self.next() % n.max(1) as u64) as usize
        }
        fn chance(&mut self, percent: usize) -> bool {
            self.below(100) < percent
        }
        fn number(&mut self, most: f64) -> f64 {
            round((self.below(20001) as f64 / 10000.0 - 1.0) * most, 3)
        }
    }

    /// A node of a scene someone could have made: with or without a name, a
    /// place, a turn, a size; written as whole numbers here and there, with
    /// its keys in any order.
    fn any_node(d: &mut Dice, depth: usize, whole: bool) -> Value {
        let mut fields: Vec<(String, Value)> = Vec::new();
        if d.chance(60) {
            fields.push(("name".into(), json!(format!("n{}", d.below(20)))));
        }
        if d.chance(80) {
            fields.push(("position".into(), if d.chance(30) { json!([d.below(9), 1, -(d.below(4) as i64)]) } else { json!([d.number(9.0), d.number(3.0), d.number(9.0)]) }));
        }
        if d.chance(40) {
            fields.push(("rotation".into(), json!([d.number(170.0), d.number(80.0), d.number(170.0)])));
        }
        if d.chance(30) {
            fields.push(("scale".into(), json!(0.2 + d.below(40) as f64 / 10.0)));
        }
        for (key, v) in [("material", json!("brass")), ("locked", json!(true)), ("disabled", json!(true)), ("gravity", json!(false)), ("friction", json!(0.7))] {
            if d.chance(12) && (whole || key == "material" || key == "disabled") {
                fields.push((key.into(), v));
            }
        }
        let kids = |d: &mut Dice, whole: bool| Value::Array((0..1 + d.below(4)).map(|_| any_node(d, depth + 1, whole)).collect());
        let kind = if depth > 3 { 0 } else { d.below(10) };
        match kind {
            1 | 2 if whole => fields.extend([("type".into(), json!("group")), ("children".into(), kids(d, true))]),
            3 | 4 => fields.extend([("type".into(), json!(["union", "difference", "intersection"][d.below(3)])), ("children".into(), kids(d, false))]),
            5 => fields.extend([("type".into(), json!("repeat")), ("period".into(), json!([2, 0, 3])), ("child".into(), any_node(d, depth + 1, false))]),
            6 => {
                let ty = ["twist", "bend", "round", "mirror"][d.below(4)];
                let set = match ty {
                    "round" => ("radius", json!(0.05)),
                    "mirror" => ("axes", json!("x")),
                    _ => ("amount", json!(0.3)),
                };
                fields.extend([("type".into(), json!(ty)), (set.0.into(), set.1), ("child".into(), any_node(d, depth + 1, false))]);
            }
            7 if depth == 0 => fields.extend([("type".into(), json!("emitter")), ("rate".into(), json!(1)), ("emit".into(), json!({ "type": "sphere", "radius": 0.1 }))]),
            8 if depth == 0 => fields.push(("type".into(), json!(["plane", "terrain"][d.below(2)]))),
            _ => fields.push(("type".into(), json!(["sphere", "box", "torus"][d.below(3)]))),
        }
        for i in (1..fields.len()).rev() {
            fields.swap(i, d.below(i + 1));
        }
        Value::Object(fields.into_iter().collect())
    }

    fn any_scene(d: &mut Dice) -> Value {
        let n = 1 + d.below(7);
        json!({ "camera": { "position": [0, 1, 5] }, "materials": { "brass": { "metallic": 1 } }, "objects": (0..n).map(|_| any_node(d, 0, true)).collect::<Vec<_>>() })
    }

    fn all_places(objects: &[Value]) -> Vec<Place> {
        fn walk(n: &Value, at: Place, out: &mut Vec<Place>) {
            out.push(at.clone());
            for (k, c) in doc::children(n).into_iter().enumerate() {
                walk(c, (at.0, [at.1.as_slice(), &[k]].concat()), out);
            }
        }
        let mut out = Vec::new();
        objects.iter().enumerate().for_each(|(i, n)| walk(n, (i, vec![]), &mut out));
        out
    }

    /// Any selection: a few nodes, some with what is in them, some twice;
    /// the first, the last, or all of the objects.
    fn any_places(d: &mut Dice, objects: &[Value]) -> Vec<Place> {
        let all = all_places(objects);
        let top = |i: usize| (i, vec![]);
        match d.below(8) {
            0 => (0..objects.len()).map(top).collect(),
            1 => vec![top(0), top(objects.len() - 1)],
            2 => vec![top(0)],
            3 => vec![top(objects.len() - 1)],
            4 => all,
            _ => {
                let mut out = Vec::new();
                for _ in 0..1 + d.below(5) {
                    let p = all[d.below(all.len())].clone();
                    if d.chance(30) {
                        out.extend(all.iter().find(|q| q.0 == p.0 && q.1.len() > p.1.len() && q.1.starts_with(&p.1)).cloned());
                    }
                    if d.chance(20) {
                        out.push(p.clone());
                    }
                    out.push(p);
                }
                out
            }
        }
    }

    /// Where every whole object that shows is in the world and what it is
    /// made of, as the compiler places them (scene/mod.rs `compose`), in any
    /// order.
    fn seen(objects: &[Value]) -> Vec<(V3, M3, f64, String)> {
        fn walk(n: &Value, frame: Frame, given: &Map<String, Value>, out: &mut Vec<(V3, M3, f64, String)>) {
            if is(Some(n), "disabled") {
                return;
            }
            let mut n = n.clone();
            for (k, v) in given {
                n.as_object_mut().unwrap().entry(k.clone()).or_insert(v.clone());
            }
            let (t, r, s) = pose(&n);
            if type_of(&n) == "group" {
                let given: Map<String, Value> = n.as_object().unwrap().iter().filter(|(k, _)| HANDED_DOWN.contains(&k.as_str())).map(|(k, v)| (k.clone(), v.clone())).collect();
                doc::children(&n).into_iter().for_each(|c| walk(c, frame.within((t, r, s)), &given, out));
                return;
            }
            let o = n.as_object_mut().unwrap();
            for k in ["position", "rotation", "scale", "name", "locked", "gravity"] {
                o.shift_remove(k);
            }
            let mut keys: Vec<String> = o.iter().map(|(k, v)| format!("{k}={v}")).collect();
            keys.sort();
            let f = frame.within((t, r, s));
            out.push((f.t, f.r, f.s, keys.join(",")));
        }
        let mut out = Vec::new();
        objects.iter().for_each(|n| walk(n, Frame::WORLD, &Map::new(), &mut out));
        out
    }

    /// The same things in the same places, to a tenth of a millimetre and a
    /// thousandth of a degree or so.
    fn alike(a: &[Value], b: &[Value]) -> Result<(), String> {
        let (a, mut b) = (seen(a), seen(b));
        if a.len() != b.len() {
            return Err(format!("{} objects, then {}", a.len(), b.len()));
        }
        for x in &a {
            let near = |y: &(V3, M3, f64, String)| {
                x.3 == y.3 && (0..3).all(|i| (x.0[i] - y.0[i]).abs() < 2e-3) && (x.2 / y.2 - 1.0).abs() < 1e-4 && (0..9).all(|i| (x.1[i / 3][i % 3] - y.1[i / 3][i % 3]).abs() < 1e-4)
            };
            let Some(i) = b.iter().position(near) else { return Err(format!("{x:?} is gone")) };
            b.swap_remove(i);
        }
        Ok(())
    }

    /// Everything that can be done to several, by name.
    fn every_edit(d: &mut Dice, objects: &[Value], places: &[Place]) -> Vec<(&'static str, Option<Done>)> {
        let sel = Selection::of(places.to_vec());
        let all = there(objects, places);
        let moves: Vec<(Place, V3)> = all.iter().map(|p| (p.clone(), [d.number(3.0), d.number(3.0), 0.0])).collect();
        let grip = Grip::of(objects, places, None);
        let by_hand = |act: &dyn Fn(&Grip, &mut Vec<Value>)| {
            grip.as_ref().map(|g| {
                let mut done = each(objects, &[], "by hand".into(), 0, &sel, |_| {});
                act(g, &mut done.objects);
                done
            })
        };
        let (dist, angle, f) = (d.number(5.0), d.number(3.0), 0.05 + d.below(300) as f64 / 100.0);
        vec![
            ("delete", delete(objects, places)),
            ("duplicate", duplicate(objects, places, [0.6, 0.0, 0.6])),
            ("repeat", repeat(objects, places, 1 + d.below(4), [1.5, 0.0, 0.0])),
            ("material", material(objects, &sel, Some(&json!({ "color": [1, 0, 0] })))),
            ("no material", material(objects, &sel, None)),
            ("hide", hide(objects, &sel)),
            ("lock", lock(objects, &sel)),
            ("group", group(objects, places).ok()),
            ("ungroup", ungroup(objects, places)),
            ("move", moved(objects, &sel, &moves, "move".into())),
            ("slide", by_hand(&|g, o| g.slide(o, 1, dist))),
            ("turn", by_hand(&|g, o| g.turn(o, &about(g.axis(0), angle)))),
            ("resize", by_hand(&|g, o| g.resize(o, f))),
        ]
    }

    /// Every edit, on any selection of any scene: undone, the document is
    /// what it was to the letter, and redone, what the edit made; the
    /// selection comes back with it both ways; what was not touched is as it
    /// was; and every object is where the edit says it went.
    #[test]
    fn every_edit_is_undone_to_the_letter() {
        let now = Settings::default();
        let mut tried: std::collections::BTreeMap<&str, usize> = Default::default();
        for seed in 0..700u64 {
            let mut d = Dice(seed * 7919 + 1);
            let scene = any_scene(&mut d);
            let objects = scene["objects"].as_array().unwrap().clone();
            let places = any_places(&mut d, &objects);
            let sel = Selection::of(places.clone());
            for (what, done) in every_edit(&mut d, &objects, &places) {
                let Some(done) = done else { continue };
                *tried.entry(what).or_default() += 1;
                let at = format!("seed {seed}: {what} of {places:?} in {scene}");
                assert!(done.sel.places().iter().all(|p| node(&done.objects, p).is_some()), "selects what is not there: {:?}: {at}", done.sel);
                assert!(!serde_json::to_string(&done.objects).unwrap().contains("\\u0000"), "a mark is left: {at}");
                // each object that has a place still is what stood there,
                // whole where nothing of it was selected
                assert_eq!(done.from.len(), objects.len());
                for (i, to) in done.from.iter().enumerate() {
                    let picked = places.iter().any(|p| p.0 == i);
                    match to {
                        Some(j) if !picked => assert_eq!(objects[i].to_string(), done.objects[*j].to_string(), "object {i}: {at}"),
                        Some(j) => assert_eq!(objects[i]["type"], done.objects[*j]["type"], "object {i}: {at}"),
                        None => assert!(picked, "object {i} went, unselected: {at}"),
                    }
                }
                let mut doc = Doc::new(scene.clone());
                doc.frame(None, &sel);
                let mut v = scene.clone();
                v["objects"] = Value::Array(done.objects.clone());
                doc.put(done.name.clone(), v.clone(), &sel, &done.sel);
                assert_eq!(doc.v.to_string(), v.to_string());
                if v == scene {
                    // (nothing came of it: no step to go back)
                    assert!(doc.undo(&now).is_none(), "{at}");
                    continue;
                }
                // (something else is selected meanwhile)
                doc.frame(None, &Selection::None);
                let back = doc.undo(&now).unwrap();
                assert_eq!(doc.v.to_string(), scene.to_string(), "undone: {at}");
                assert!(!doc.dirty);
                assert_eq!((back.what.as_str(), back.sel), (done.name.as_str(), Some(sel.clone())), "{at}");
                doc.frame(None, &Selection::Node { top: 0, sub: vec![] });
                let back = doc.redo(&now).unwrap();
                assert_eq!(doc.v.to_string(), v.to_string(), "redone: {at}");
                assert_eq!(back.sel, Some(done.sel.clone()), "{at}");
                doc.undo(&now).unwrap();
                assert_eq!(doc.v.to_string(), scene.to_string(), "undone again: {at}");
            }
        }
        for what in ["delete", "duplicate", "repeat", "material", "no material", "hide", "lock", "group", "ungroup", "move", "slide", "turn", "resize"] {
            assert!(tried.get(what).is_some_and(|n| *n > 100), "{what} was hardly tried: {tried:?}");
        }
    }

    /// Any number of edits one after another on what each leaves selected,
    /// then all of them undone.
    #[test]
    fn a_long_run_of_edits_comes_all_the_way_back() {
        let now = Settings::default();
        for seed in 0..150u64 {
            let mut d = Dice(seed * 104_729 + 5);
            let scene = any_scene(&mut d);
            let mut doc = Doc::new(scene.clone());
            let mut sel = Selection::None;
            let mut states = vec![doc.v.to_string()];
            for _ in 0..12 {
                let objects = doc.objects().to_vec();
                if objects.is_empty() || all_places(&objects).len() > 400 {
                    break;
                }
                let places = if d.chance(50) && !sel.places().is_empty() { sel.places() } else { any_places(&mut d, &objects) };
                sel = Selection::of(places.clone());
                let mut edits = every_edit(&mut d, &objects, &places);
                let Some(done) = edits.swap_remove(d.below(edits.len())).1 else { continue };
                let mut v = doc.v.clone();
                v["objects"] = Value::Array(done.objects);
                if v == doc.v {
                    continue;
                }
                doc.frame(None, &sel);
                doc.put(done.name, v, &sel, &done.sel);
                sel = done.sel;
                states.push(doc.v.to_string());
            }
            for want in states.iter().rev().skip(1) {
                doc.undo(&now).expect("a step for each edit");
                assert_eq!(doc.v.to_string(), *want, "seed {seed}");
            }
            assert!(!doc.can_undo());
            for want in states.iter().skip(1) {
                doc.redo(&now).unwrap();
                assert_eq!(doc.v.to_string(), *want, "seed {seed}, again");
            }
        }
    }

    /// Grouped, and taken apart, everything stands where it stood and looks
    /// as it did; and what is grouped as it was made comes back to the very
    /// numbers.
    #[test]
    fn a_group_made_and_taken_apart_moves_nothing() {
        let (mut made, mut apart) = (0, 0);
        for seed in 0..600u64 {
            let mut d = Dice(seed * 31 + 7);
            let scene = any_scene(&mut d);
            let objects = scene["objects"].as_array().unwrap().clone();
            let places = any_places(&mut d, &objects);
            if let Ok(g) = group(&objects, &places) {
                made += 1;
                alike(&objects, &g.objects).unwrap_or_else(|e| panic!("seed {seed}: grouped {places:?} of {scene}: {e}"));
                let Selection::Node { top, sub } = &g.sel else { panic!("one group is selected") };
                let back = ungroup(&g.objects, &[(*top, sub.clone())]).unwrap();
                alike(&objects, &back.objects).unwrap_or_else(|e| panic!("seed {seed}: and apart, {places:?} of {scene}: {e}"));
                assert_eq!(back.sel.places().len(), there(&objects, &places).len());
            }
            if let Some(u) = ungroup(&objects, &places) {
                apart += 1;
                alike(&objects, &u.objects).unwrap_or_else(|e| panic!("seed {seed}: apart {places:?} of {scene}: {e}"));
            }
        }
        assert!(made > 100 && apart > 100, "{made} grouped, {apart} apart");
        let o = vec![json!({ "type": "box", "position": [0.1, 0.2, 0.3], "locked": true }), json!({ "type": "sphere", "position": [1.7, 0.45, -2.125] })];
        let g = group(&o, &[(0, vec![]), (1, vec![])]).unwrap();
        assert_eq!((g.name.as_str(), &g.objects[0]["locked"]), ("group 2 objects", &json!(true)));
        let back = ungroup(&g.objects, &[(0, vec![])]).unwrap();
        assert_eq!(serde_json::to_string(&back.objects).unwrap(), serde_json::to_string(&o).unwrap());
        assert_eq!(back.name, "take group apart");
    }

    /// What cannot be grouped says why, and stays.
    #[test]
    fn a_group_takes_whole_objects_of_one_list() {
        let o = vec![
            json!({ "type": "union", "name": "lamp", "children": [{ "type": "box" }, { "type": "cone", "name": "shade" }] }),
            json!({ "type": "emitter" }),
            json!({ "type": "group", "children": [{ "type": "box" }, { "type": "sphere" }] }),
            json!({ "type": "box" }),
        ];
        let err = |p: &[Place]| group(&o, p).unwrap_err();
        assert!(err(&[(0, vec![1]), (3, vec![])]).contains("shade is a part of lamp"));
        assert!(err(&[(2, vec![1]), (3, vec![])]).contains("different groups"));
        assert!(err(&[(1, vec![]), (3, vec![])]).contains("emitter"));
        assert!(err(&[]).contains("first"));
        // two members of one group: a group in it
        let g = group(&o, &[(2, vec![0]), (2, vec![1])]).unwrap();
        assert_eq!(g.sel, Selection::Node { top: 2, sub: vec![0] });
        assert_eq!((g.objects[2]["children"].as_array().unwrap().len(), g.objects[2]["children"][0]["type"].as_str()), (1, Some("group")));
    }

    #[test]
    fn a_combinator_keeps_a_part() {
        let o = vec![json!({ "type": "union", "name": "lamp", "children": [{ "type": "box" }, { "type": "cone" }, { "type": "torus" }] }), json!({ "type": "box" })];
        let d = delete(&o, &[(0, vec![0]), (0, vec![1]), (0, vec![2])]).unwrap();
        assert_eq!((d.objects[0]["children"].to_string().as_str(), d.left, d.name.as_str()), (r#"[{"type":"box"}]"#, 1, "delete 2 parts"));
        assert_eq!(d.sel, Selection::Node { top: 0, sub: vec![] });
        // the whole of it goes, whatever parts are selected too
        let d = delete(&o, &[(0, vec![1]), (0, vec![]), (1, vec![])]).unwrap();
        assert_eq!((d.objects.len(), d.sel, d.name.as_str()), (0, Selection::None, "delete 2 objects"));
        // what a modifier is on goes with it; what an emitter sends out stays
        let o = [json!({ "type": "twist", "child": { "type": "box" } }), json!({ "type": "emitter", "emit": { "type": "sphere" } })];
        assert_eq!(delete(&o, &[(0, vec![0])]).unwrap().objects.len(), 1);
        assert!(delete(&o, &[(1, vec![0])]).is_none());
    }

    #[test]
    fn copies_keep_their_arrangement() {
        let o = vec![json!({ "type": "box", "name": "a", "position": [0, 1, 0] }), json!({ "type": "box", "position": [0.6, 1, 0.6] }), json!({ "type": "sphere" })];
        let d = duplicate(&o, &[(0, vec![]), (1, vec![])], [0.6, 0.0, 0.6]).unwrap();
        assert_eq!(d.from, [Some(0), Some(1), Some(4)]);
        assert_eq!(d.sel.places(), [(2, vec![]), (3, vec![])]);
        assert_eq!((&d.objects[2]["position"], &d.objects[2]["name"], &d.objects[3]["position"]), (&json!([0.6, 1.0, 0.6]), &json!("a copy"), &json!([1.2, 1.0, 1.2])));
        // a row: named by number, all of it selected
        let d = repeat(&o, &[(0, vec![])], 3, [2.0, 0.0, 0.0]).unwrap();
        assert_eq!((d.name.as_str(), d.sel.places().len()), ("repeat a 3 times", 4));
        assert_eq!((&d.objects[3]["position"], &d.objects[3]["name"]), (&json!([6.0, 1.0, 0.0]), &json!("a 4")));
        // pasted where the originals stand: both aside by the same way, far
        // enough that neither lands on one of them
        let mut paste = o[..2].to_vec();
        aside(&mut paste, &o);
        assert_eq!((&paste[0]["position"], &paste[1]["position"]), (&json!([1.2, 1.0, 1.2]), &json!([1.8, 1.0, 1.8])));
        let mut elsewhere = vec![json!({ "type": "box", "name": "b", "position": [9, 9, 9] })];
        aside(&mut elsewhere, &o);
        assert_eq!(elsewhere[0].to_string(), r#"{"type":"box","name":"b","position":[9,9,9]}"#);
        // one of them there still: that one goes aside, not onto another of
        // them, and the rest come back where they were, by their names
        let was = [json!({ "type": "box", "name": "b", "position": [9, 9, 9] }), json!({ "type": "box", "name": "a", "position": [0, 1, 0] }), json!({ "type": "box", "name": "c", "position": [1.2, 1, 1.2] })];
        let mut some = was.to_vec();
        aside(&mut some, &o);
        assert_eq!((&some[0], &some[2]), (&was[0], &was[2]));
        assert_eq!((&some[1]["position"], &some[1]["name"]), (&json!([1.8, 1.0, 1.8]), &json!("a copy")));
    }

    /// However many are selected, Repeat makes no more than a scene can hold.
    #[test]
    fn repeat_has_an_end() {
        let many = |n: usize| -> Vec<Value> { (0..n).map(|i| json!({ "type": "box", "position": [i, 0, 0] })).collect() };
        for (n, times, want) in [(1, 9000, 500), (4, 500, 2000), (3, 9000, 1500), (7, 500, 1995), (1600, 500, 1600), (1, 7, 7)] {
            let o = many(n);
            let places: Vec<Place> = (0..n).map(|i| (i, vec![])).collect();
            assert_eq!(repeat(&o, &places, times, [0.0, 1.0, 0.0]).unwrap().objects.len(), n + want, "{n} things, {times} times");
        }
    }

    /// What a lock holds: the node, and all that is in it.
    #[test]
    fn a_lock_holds_what_is_in_it() {
        let o = vec![
            json!({ "type": "group", "locked": true, "children": [{ "type": "group", "children": [{ "type": "box" }] }] }),
            json!({ "type": "group", "children": [{ "type": "box", "locked": true }, { "type": "union", "children": [{ "type": "box" }] }] }),
        ];
        for (at, want) in [((0, vec![]), true), ((0, vec![0]), true), ((0, vec![0, 0]), true), ((1, vec![]), false), ((1, vec![0]), true), ((1, vec![1, 0]), false)] {
            assert_eq!(held(&o, &at), want, "{at:?}");
        }
    }

    /// All are all that show: hidden and shown again, the scene is as it was.
    #[test]
    fn all_leaves_the_hidden_ones_out() {
        let o = vec![json!({ "type": "plane" }), json!({ "type": "box", "disabled": true }), json!({ "type": "sphere", "disabled": false })];
        assert_eq!(all(&o), [(0, vec![]), (2, vec![])]);
        let sel = Selection::of(all(&o));
        let hidden = hide(&o, &sel).unwrap();
        let shown = hide(&hidden.objects, &sel).unwrap();
        assert_eq!(shown.objects[1], o[1]);
    }

    /// A part copied on its own stands where it was seen, in the colour it
    /// had there.
    #[test]
    fn a_part_stands_on_its_own_where_it_was() {
        let o = vec![json!({ "type": "group", "position": [10, 0, 0], "rotation": [0, 90, 0], "scale": 2, "material": "red", "children": [
            { "type": "union", "position": [1, 0, 0], "children": [{ "type": "box", "position": [0, 1, 0], "rotation": [0, 0, 30] }, { "type": "sphere" }] }
        ] })];
        let n = on_their_own(&o, &[(0, vec![0, 0])]).remove(0);
        assert_eq!((&n["position"], &n["material"], &n["scale"]), (&json!([10.0, 2.0, -2.0]), &json!("red"), &json!(2.0)));
        let (want, got) = (mul(&euler([0.0, 90.0, 0.0]), &euler([0.0, 0.0, 30.0])), pose(&n).1);
        assert!((0..9).all(|i| (want[i / 3][i % 3] - got[i / 3][i % 3]).abs() < 1e-5), "{n}");
    }

    /// Where a part stands is where the compiler puts it, and what the
    /// handles do to it in the world is what is seen to happen.
    #[test]
    fn a_grip_moves_in_the_world() {
        let mut tried = 0;
        for seed in 0..500u64 {
            let mut d = Dice(seed * 17 + 3);
            let scene = any_scene(&mut d);
            let objects = scene["objects"].as_array().unwrap().clone();
            let places = any_places(&mut d, &objects);
            let Some(g) = Grip::of(&objects, &places, None) else { continue };
            tried += 1;
            let where_ = |objects: &[Value]| Grip::of(objects, &places, None).unwrap().held.iter().map(|h| (h.frame.out(h.pose.0), mul(&h.frame.r, &h.pose.1), h.frame.s * h.pose.2)).collect::<Vec<_>>();
            let near = |a: V3, b: V3| (0..3).all(|i| (a[i] - b[i]).abs() < 1e-3);
            let was = where_(&objects);
            let m = g.middle;
            // slid, the arrangement as it was
            let mut o = objects.clone();
            g.slide(&mut o, 2, 1.25);
            for (a, b) in was.iter().zip(where_(&o)) {
                assert!(near(add(a.0, times(g.axis(2), 1.25)), b.0), "seed {seed}: {a:?} {b:?} {places:?} {scene}");
            }
            // turned about the middle, and as much back
            let q = about(g.axis(1), 0.8);
            let mut o = objects.clone();
            g.turn(&mut o, &q);
            let now = where_(&o);
            for (a, b) in was.iter().zip(&now) {
                assert!(near(add(m, apply(&q, sub(a.0, m))), b.0), "seed {seed}: {a:?} {b:?}");
                let want = mul(&q, &a.1);
                assert!((0..9).all(|i| (want[i / 3][i % 3] - b.1[i / 3][i % 3]).abs() < 1e-4), "seed {seed}: turned {want:?} {:?}", b.1);
            }
            // and resized: twice as large, twice as far from the middle
            let mut o = objects.clone();
            g.resize(&mut o, 2.0);
            for (a, b) in was.iter().zip(where_(&o)) {
                assert!(near(add(m, times(sub(a.0, m), 2.0)), b.0) && (b.2 / a.2 - 2.0).abs() < 1e-3, "seed {seed}: {a:?} {b:?}");
            }
            // dragged and brought back before it is let go: as it was
            g.slide(&mut o, 0, 0.0);
            assert_eq!(serde_json::to_string(&o).unwrap(), serde_json::to_string(&objects).unwrap(), "seed {seed}");
        }
        assert!(tried > 300, "{tried}");
    }

    /// The compiled scene agrees on where the parts of a boolean and the
    /// copies of a repeat are.
    #[test]
    fn a_part_stands_where_it_is_compiled() {
        use crate::scene::{Scene, Shape, TerrainCache};
        let v = json!({ "objects": [{ "type": "group", "position": [4, 1, -3], "rotation": [20, 40, 10], "scale": 1.5, "children": [
            { "type": "union", "position": [1, 0.5, 0], "rotation": [0, 0, 30], "children": [
                { "type": "sphere", "radius": 0.2 },
                { "type": "round", "radius": 0.01, "position": [0, 1, 0], "scale": 0.5, "child": { "type": "sphere", "radius": 0.2, "position": [0.4, 0.3, 0.2] } }
            ] }
        ] }] });
        let scene = Scene::from_value(&v, &mut TerrainCache::default()).unwrap();
        let o = &scene.objects[0];
        let Shape::Sdf(p) = &o.shape else { panic!("a program") };
        for path in [vec![0, 0], vec![0, 1, 0]] {
            let id = o.node_id(&path[1..]).unwrap();
            let b = p.leaf_bounds.iter().find(|b| (b.0 >> 16) as usize == id).unwrap().1;
            let at = (0, path);
            let objects = v["objects"].as_array().unwrap();
            let s = stand(objects, &at, None).unwrap().unwrap();
            let c = s.frame.out(pose(node(objects, &at).unwrap()).0);
            assert!((b.center() - vec(c)).length() < 1e-3, "{at:?}: {:?} compiled, {c:?}", b.center());
        }
    }

    /// In a repeat it is the copy that was clicked; in a twist or a bend, or
    /// what an emitter sends out, there are no handles, and it says which.
    #[test]
    fn where_there_are_no_handles() {
        let o = vec![
            json!({ "type": "repeat", "period": [2, 0, 3], "count": [2, 0, 1], "position": [1, 0, 0], "child": { "type": "sphere", "position": [0.2, 0.5, 0] } }),
            json!({ "type": "twist", "name": "column", "amount": 1, "child": { "type": "union", "children": [{ "type": "box" }] } }),
            json!({ "type": "emitter", "emit": { "type": "sphere" } }),
            json!({ "type": "mirror", "axes": "x", "child": { "type": "sphere", "position": [1, 0, 0] } }),
            json!({ "type": "plane" }),
            json!({ "type": "difference", "children": [{ "type": "box" }, { "type": "plane", "position": [0, 1, 0] }] }),
        ];
        let at = |near: Option<[f32; 3]>| stand(&o, &(0, vec![0]), near.map(Vec3::from_array)).unwrap().unwrap();
        assert_eq!((at(None).frame.t, at(None).copies), ([1.0, 0.0, 0.0], Some("repeat")));
        assert_eq!(at(Some([5.1, 0.6, -2.8])).frame.t, [5.0, 0.0, -3.0]);
        // (past the last copy: the last)
        assert_eq!(at(Some([900.0, 0.0, 900.0])).frame.t, [5.0, 0.0, 3.0]);
        assert_eq!(stand(&o, &(1, vec![0, 0]), None), Some(Err(Fixed::Bent("twist".into()))));
        assert_eq!(stand(&o, &(1, vec![]), None).unwrap().unwrap().frame, Frame::WORLD);
        // (what is twisted, as a whole, goes with its twist)
        assert_eq!(grabbed(&o, &(1, vec![0]), None).unwrap().unwrap().0, (1, vec![]));
        assert_eq!(grabbed(&o, &(1, vec![0, 0]), None), Some(Err(Fixed::Bent("twist".into()))));
        assert_eq!(grabbed(&o, &(0, vec![0]), None).unwrap().unwrap().0, (0, vec![0]));
        assert_eq!((grabbed(&o, &(2, vec![0]), None), grabbed(&o, &(4, vec![]), None)), (Some(Err(Fixed::SentOut)), None));
        assert_eq!(stand(&o, &(2, vec![0]), None), Some(Err(Fixed::SentOut)));
        assert_eq!(stand(&o, &(3, vec![0]), None).unwrap().unwrap().copies, Some("mirror"));
        assert_eq!(stand(&o, &(9, vec![]), None), None);
        assert!(!movable(&o, &(4, vec![])) && movable(&o, &(5, vec![1])) && !movable(&o, &(5, vec![7])));
        // (several: what has handles moves, the rest is counted)
        let g = Grip::of(&o, &[(0, vec![]), (1, vec![0, 0]), (4, vec![]), (3, vec![0])], None).unwrap();
        assert_eq!((g.held.len(), g.left), (2, 2));
        assert!(Grip::of(&o, &[(4, vec![]), (1, vec![0, 0])], None).is_none());
    }

    /// Shift + click: whole objects, but for the parts of one.
    #[test]
    fn a_click_gathers_what_people_mean() {
        let tree = || json!({ "type": "union", "children": [{ "type": "cylinder" }, { "type": "sphere" }] });
        let o = vec![tree(), tree(), json!({ "type": "group", "children": [tree(), { "type": "box" }] })];
        let sel = |p: &[(usize, &[usize])]| Selection::of(p.iter().map(|p| (p.0, p.1.to_vec())).collect());
        let click = |s: &Selection, top: usize, sub: &[usize]| gathered(&o, s, (top, sub.to_vec()));
        // the first one is what a click takes
        assert_eq!(click(&Selection::None, 0, &[1]), sel(&[(0, &[1])]));
        // another part of the same tree, and off again
        let two = click(&sel(&[(0, &[1])]), 0, &[0]);
        assert_eq!(two, sel(&[(0, &[1]), (0, &[0])]));
        assert_eq!(click(&two, 0, &[1]), sel(&[(0, &[0])]));
        // another tree: both trees; the first again: it goes
        let trees = click(&sel(&[(0, &[1])]), 1, &[0]);
        assert_eq!(trees, sel(&[(0, &[]), (1, &[])]));
        assert_eq!(click(&trees, 0, &[1]), sel(&[(1, &[])]));
        // two members of a group, and an object beside it
        let members = click(&sel(&[(2, &[0, 1])]), 2, &[1]);
        assert_eq!(members, sel(&[(2, &[0]), (2, &[1])]));
        assert_eq!(click(&members, 1, &[1]), sel(&[(2, &[0]), (2, &[1]), (1, &[])]));
        // the only one taken away: nothing
        assert_eq!(click(&sel(&[(1, &[])]), 1, &[0]), Selection::None);
    }

    #[test]
    fn they_are_called_by_what_they_are() {
        let o = vec![json!({ "type": "union", "name": "lamp", "children": [{ "type": "box" }, { "type": "cone" }] }), json!({ "type": "group", "children": [{ "type": "box" }] }), json!({ "type": "box" })];
        let of = |p: &[(usize, &[usize])]| said(&o, &p.iter().map(|p| (p.0, p.1.to_vec())).collect::<Vec<_>>());
        assert_eq!(of(&[(0, &[])]), "lamp");
        assert_eq!(of(&[(0, &[]), (2, &[]), (1, &[0])]), "3 objects");
        assert_eq!(of(&[(0, &[0]), (0, &[1])]), "2 parts");
        assert_eq!(of(&[(0, &[0]), (1, &[]), (2, &[])]), "2 objects and 1 part");
        // a part whose object is selected too goes with it
        assert_eq!(roots(vec![(0, vec![1]), (2, vec![]), (0, vec![]), (2, vec![])]), [(0, vec![]), (2, vec![])]);
    }

    #[test]
    fn hidden_and_locked_with_what_they_are_in() {
        let o = vec![json!({ "type": "twist", "name": "column", "child": { "type": "box" } }), json!({ "type": "box", "disabled": true, "radius": 1 }), json!({ "type": "emitter", "emit": { "type": "sphere" } }), json!({ "type": "plane" })];
        let sel = |p: &[(usize, &[usize])]| Selection::of(p.iter().map(|p| (p.0, p.1.to_vec())).collect());
        // a shape in a modifier hides with it
        let d = hide(&o, &sel(&[(0, &[0])])).unwrap();
        assert_eq!((d.name.as_str(), &d.objects[0]["disabled"], d.objects[0]["child"].get("disabled")), ("hide box", &json!(true), None));
        // one shown and one hidden: both hidden; both hidden: both shown
        let two = sel(&[(0, &[]), (1, &[])]);
        let d = hide(&o, &two).unwrap();
        assert!(d.name == "hide 2 objects" && all_hidden(&d.objects, &two.places()));
        let d = hide(&d.objects, &two).unwrap();
        assert_eq!((d.name.as_str(), d.objects[1].to_string().as_str()), ("show 2 objects", r#"{"type":"box","radius":1}"#));
        assert!(hide(&o, &sel(&[(2, &[0])])).is_none());
        // locked: the object a part is in; the ground always is
        let d = lock(&o, &sel(&[(0, &[0]), (3, &[])])).unwrap();
        assert_eq!((d.name.as_str(), d.objects[3].get("locked")), ("lock column", None));
        assert!(all_locked(&d.objects, &[(0, vec![0])]));
        assert!(lock(&o, &sel(&[(3, &[])])).is_none());
    }

    #[test]
    fn lined_up_and_spaced_out() {
        let s = [(0.0, 1.0), (3.0, 7.0), (2.0, 2.5)];
        let to = |by: Vec<f64>| s.iter().zip(by).map(|(s, d)| (s.0 + d, s.1 + d)).collect::<Vec<_>>();
        assert_eq!(to(line_up(&s, -1)), [(0.0, 1.0), (0.0, 4.0), (0.0, 0.5)]);
        assert_eq!(to(line_up(&s, 0)), [(3.0, 4.0), (1.5, 5.5), (3.25, 3.75)]);
        assert_eq!(to(line_up(&s, 1)), [(6.0, 7.0), (3.0, 7.0), (6.5, 7.0)]);
        // 7 m with 5.5 of it filled: two gaps of 0.75
        assert_eq!(to(space_out(&s)), [(0.0, 1.0), (3.0, 7.0), (1.75, 2.25)]);
        assert_eq!(space_out(&s[..2]), [0.0, 0.0]);
        assert!(space_out(&[]).is_empty() && line_up(&[], 0).is_empty());
    }

    /// What a scene file may hold that no one would write.
    #[test]
    fn odd_scenes_are_no_trouble() {
        let o = vec![
            json!(5),
            json!({ "type": "group", "scale": 0, "position": [1e300, 0, 0], "children": [{ "type": "box", "position": "here" }, null] }),
            json!({ "type": "repeat", "period": [0, 1e-300, -2], "count": [1, "x"], "child": { "type": "sphere" } }),
            json!({ "children": [] }),
            json!({ "type": "union", "rotation": [1e30, 1, 1], "scale": -3, "children": [{ "type": "box", "scale": 1e200 }] }),
        ];
        let all = all_places(&o);
        let mut d = Dice(3);
        for k in 0..all.len() {
            let _ = every_edit(&mut d, &o, &all[k..]);
            let _ = stand(&o, &all[k], Some(Vec3::new(1.0, 2.0, 3.0)));
            let _ = on_their_own(&o, &all[k..=k]);
        }
    }
}

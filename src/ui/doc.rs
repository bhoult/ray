//! The scene being edited: the JSON document itself (so saving writes back
//! what was loaded, plus the edits, in the same key order), node addressing,
//! and undo / redo (history.rs says what a step is called).

use super::history::{change, name_of};
use crate::math::{Mat3, Vec3};
use crate::settings::Settings;
use serde_json::{Map, Value};
use std::time::Instant;

/// Where a node stands in the document as it is now: `objects[top]`, then
/// child indices down its tree. (An edit that puts objects in or takes them
/// out says where the others went: several.rs `Done::from`.)
pub type Place = (usize, Vec<usize>);

/// What the inspector shows, and what the edits work on.
#[derive(Clone, Debug, PartialEq, Default)]
pub enum Selection {
    #[default]
    None,
    /// `objects[top]`, then child indices down its tree
    Node { top: usize, sub: Vec<usize> },
    /// two or more (`of` sees to it), each once, in the order they were
    /// picked; one may be inside another
    Several(Vec<Place>),
}

impl Selection {
    /// These places: none, the one, or several.
    pub fn of(places: Vec<Place>) -> Selection {
        let mut once: Vec<Place> = Vec::with_capacity(places.len());
        let mut seen = std::collections::HashSet::new();
        for p in places {
            if seen.insert(p.clone()) {
                once.push(p);
            }
        }
        if once.len() > 1 {
            return Selection::Several(once);
        }
        once.pop().map_or(Selection::None, |(top, sub)| Selection::Node { top, sub })
    }

    /// What is selected, in the order it was picked.
    pub fn places(&self) -> Vec<Place> {
        match self {
            Selection::None => Vec::new(),
            Selection::Node { top, sub } => vec![(*top, sub.clone())],
            Selection::Several(places) => places.clone(),
        }
    }

    pub fn has(&self, top: usize, sub: &[usize]) -> bool {
        match self {
            Selection::None => false,
            Selection::Node { top: t, sub: s } => *t == top && s == sub,
            Selection::Several(places) => places.iter().any(|p| p.0 == top && p.1 == sub),
        }
    }

    /// With `place` too; without it, if it is there.
    pub fn toggled(&self, place: Place) -> Selection {
        let mut places = self.places();
        match places.iter().position(|p| *p == place) {
            Some(i) => _ = places.remove(i),
            None => places.push(place),
        }
        Selection::of(places)
    }

    /// The one picked last.
    pub fn last(&self) -> Option<Place> {
        match self {
            Selection::None => None,
            Selection::Node { top, sub } => Some((*top, sub.clone())),
            Selection::Several(places) => places.last().cloned(),
        }
    }

    pub fn several(&self) -> bool {
        matches!(self, Selection::Several(_))
    }

    /// Those of it that are in scene `d`.
    pub fn there(&self, d: &Value) -> Selection {
        Selection::of(self.places().into_iter().filter(|p| node_in(d, p.0, &p.1).is_some()).collect())
    }
}

pub struct Doc {
    pub v: Value,
    undo: Vec<Step>,
    redo: Vec<Step>,
    last_edit: Option<Instant>,
    pub dirty: bool,
    /// new on every change (recompile), and never the same as any other
    /// document's: what is kept for one version (compiled, the inspector's
    /// work) is not taken for a scene opened since
    pub version: u64,
    /// which document this is, whatever way it was come to: undone and done
    /// again it is the same one (a version is new each time). The one the
    /// file holds, if any: undone back to it, nothing is unsaved
    state: u64,
    saved: Option<u64>,
    /// what the user has hold of (the pointer, a field typed in), frames
    /// since, and whether the last step was made with it: until it is let
    /// go, everything it changes is that one step, however long it takes
    hand: Option<u64>,
    idle: u8,
    in_hand: bool,
    /// the step just begun goes into the one before it if it turns out to
    /// change the same thing
    may_join: bool,
    /// what is selected, as the frame began
    sel: Selection,
    /// the name of the step to be undone, as last worked out: for which
    /// version, with how many steps
    named: std::cell::RefCell<Option<(u64, usize, Option<String>)>>,
}

/// A step of the history: what it changed, as that was before it (undone:
/// as it was after).
struct Step {
    /// the scene, and which it was; none for a change of the picture alone
    v: Option<Value>,
    state: u64,
    /// the picture's settings; none where the step left them alone
    picture: Option<Settings>,
    sel: Selection,
    /// what was selected after it, where it is known (an edit of several):
    /// undone, `sel` is selected again whatever is now, and done again, this
    after: Option<Selection>,
    /// what it is called, where comparing the scenes would not say
    name: Option<String>,
}

/// What an undo (or a redo) went back to.
pub struct Back {
    pub what: String,
    /// the picture's settings to put back
    pub picture: Option<Settings>,
    /// the scene is another now
    pub scene: bool,
    /// what to select, where the step added, took out or moved objects in the
    /// list: the selection of now would be of another one
    pub sel: Option<Selection>,
}

/// Edits of the same thing no further apart than this are one step (key
/// presses; what the pointer does until it is let go is one in any case).
const JOIN_SECS: f32 = 1.0;

/// The next document version (process-wide: see Doc::version).
fn next_version() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

const UNDO_LIMIT: usize = 200;

impl Doc {
    pub fn new(v: Value) -> Doc {
        let mut v = v;
        if !v.is_object() {
            v = Value::Object(Map::new());
        }
        let version = next_version();
        Doc {
            v,
            undo: Vec::new(),
            redo: Vec::new(),
            last_edit: None,
            dirty: false,
            version,
            state: version,
            saved: Some(version),
            hand: None,
            idle: 0,
            in_hand: false,
            may_join: false,
            sel: Selection::None,
            named: Default::default(),
        }
    }

    /// A frame of the window begins with `hand` (the pointer, a field's
    /// number) on something and `sel` selected.
    pub fn frame(&mut self, hand: Option<u64>, sel: &Selection) {
        // (a widget still changes its value in the frame it is let go)
        self.idle = if hand.is_some() { 0 } else { self.idle.saturating_add(1) };
        if self.idle > 1 || (hand.is_some() && hand != self.hand) {
            self.hand = hand;
            self.in_hand = false;
        }
        if self.sel != *sel {
            self.sel = sel.clone();
        }
    }

    /// Whether the scene is as its file has it.
    pub fn set_unsaved(&mut self, on: bool) {
        self.dirty = on;
        self.saved = (!on).then_some(self.state);
    }

    pub fn objects(&self) -> &[Value] {
        self.v.get("objects").and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[])
    }

    pub fn array_mut(&mut self, key: &str) -> &mut Vec<Value> {
        let o = self.v.as_object_mut().unwrap();
        let e = o.entry(key.to_string()).or_insert_with(|| Value::Array(Vec::new()));
        if !e.is_array() {
            *e = Value::Array(Vec::new());
        }
        e.as_array_mut().unwrap()
    }

    pub fn object_mut(&mut self, key: &str) -> &mut Map<String, Value> {
        let o = self.v.as_object_mut().unwrap();
        let e = o.entry(key.to_string()).or_insert_with(|| Value::Object(Map::new()));
        if !e.is_object() {
            *e = Value::Object(Map::new());
        }
        e.as_object_mut().unwrap()
    }

    pub fn node(&self, top: usize, sub: &[usize]) -> Option<&Value> {
        node_in(&self.v, top, sub)
    }

    pub fn node_mut(&mut self, top: usize, sub: &[usize]) -> Option<&mut Value> {
        let mut n = self.v.get_mut("objects")?.as_array_mut()?.get_mut(top)?;
        for &k in sub {
            n = child_mut(n, k)?;
        }
        Some(n)
    }

    /// Records the state before an edit: a step of its own with `force`, else
    /// one with the edits before it of the same thing (a slider's drag,
    /// however slow; a key pressed again and again).
    pub fn checkpoint(&mut self, force: bool) {
        // (what is in hand began with a step of the scene's? One of the
        // picture alone holds no scene to go back to)
        let same = self.in_hand && self.undo.last().is_some_and(|s| s.v.is_some());
        if force || !same {
            let soon = self.last_edit.is_some_and(|t| t.elapsed().as_secs_f32() < JOIN_SECS);
            self.push(Step { v: Some(self.v.clone()), state: self.state, picture: None, sel: self.sel.clone(), after: None, name: None });
            self.may_join = !force && soon;
        }
        self.edited();
    }

    /// `checkpoint(true)`, for a step with a name of its own.
    pub fn step(&mut self, name: impl Into<String>) {
        self.checkpoint(true);
        if let Some(s) = self.undo.last_mut() {
            s.name = Some(name.into());
        }
    }

    /// `step`, before an edit of what is selected (several) that leaves it
    /// selected.
    pub fn step_of(&mut self, name: impl Into<String>, sel: &Selection) {
        self.step(name);
        if let Some(s) = self.undo.last_mut() {
            (s.sel, s.after) = (sel.clone(), Some(sel.clone()));
        }
    }

    /// Takes `v`, worked out from the scene as it is, for the scene: one
    /// step, which knows what was selected before it and is after. If
    /// nothing is changed by it, there is no step.
    pub fn put(&mut self, name: String, v: Value, before: &Selection, after: &Selection) {
        if v == self.v {
            return;
        }
        let old = std::mem::replace(&mut self.v, v);
        self.push(Step { v: Some(old), state: self.state, picture: None, sel: before.clone(), after: Some(after.clone()), name: Some(name) });
        self.may_join = false;
        self.edited();
        self.touch();
    }

    /// `put`, of what a key does each time it is pressed: one step with the
    /// one before it, if that did the same to the same nodes just now.
    pub fn put_more(&mut self, name: String, v: Value, sel: &Selection) {
        let soon = self.in_hand || self.last_edit.is_some_and(|t| t.elapsed().as_secs_f32() < JOIN_SECS);
        if soon && self.undo.last().is_some_and(|s| s.v.is_some() && s.name.as_ref() == Some(&name) && s.after.as_ref() == Some(sel)) {
            self.v = v;
            self.edited();
            self.touch();
        } else {
            self.put(name, v, sel, sel);
        }
    }

    /// The picture's settings (nothing of the scene) are changed from
    /// `before`: a step like any other, called `what`.
    pub fn picture(&mut self, what: &str, before: Settings) {
        let soon = self.last_edit.is_some_and(|t| t.elapsed().as_secs_f32() < JOIN_SECS);
        let same = self.undo.last().is_some_and(|s| s.v.is_none() && s.name.as_deref() == Some(what));
        if !(same && (self.in_hand || soon)) {
            self.push(Step { v: None, state: self.state, picture: Some(before), sel: self.sel.clone(), after: None, name: Some(what.to_string()) });
        }
        self.edited();
    }

    fn push(&mut self, step: Step) {
        self.undo.push(step);
        if self.undo.len() > UNDO_LIMIT {
            self.undo.remove(0);
        }
        self.redo.clear();
    }

    fn edited(&mut self) {
        self.in_hand = self.hand.is_some();
        self.last_edit = Some(Instant::now());
    }

    /// Marks the document changed (after an edit).
    pub fn touch(&mut self) {
        // (the edit is made: is it of what the step before it changed?)
        if std::mem::take(&mut self.may_join)
            && let [.., Step { v: Some(a), name: None, .. }, Step { v: Some(b), name: None, .. }] = &self.undo[..]
            && let Some(first) = change(a, b)
            && Some(first) == change(b, &self.v)
        {
            self.undo.pop();
        }
        self.dirty = true;
        self.version = next_version();
        self.state = self.version;
    }

    /// Takes the last step back; `now`: the picture's settings as they are.
    /// Steps nothing came of (a handle pressed and let go) are passed over.
    pub fn undo(&mut self, now: &Settings) -> Option<Back> {
        while let Some(step) = self.undo.pop() {
            if !self.did(&step) {
                continue;
            }
            let (back, other) = self.go(step, now);
            self.redo.push(other);
            return Some(back);
        }
        None
    }

    pub fn redo(&mut self, now: &Settings) -> Option<Back> {
        let step = self.redo.pop()?;
        let (back, other) = self.go(step, now);
        self.undo.push(other);
        Some(back)
    }

    /// Goes to where `step` leads; that, and the step that leads back here.
    fn go(&mut self, step: Step, now: &Settings) -> (Back, Step) {
        let what = self.name_of_step(&step);
        let mut other = Step { v: None, state: self.state, picture: step.picture.map(|_| *now), sel: self.sel.clone(), after: None, name: Some(what.clone()) };
        let scene = step.v.is_some();
        let mut sel = None;
        if let Some(v) = step.v {
            let old = std::mem::replace(&mut self.v, v);
            // (a selection is a place in the list: with another object there
            // than the one selected, it goes back to what it was)
            let of = |d: &Value, s: &Selection| -> Option<Vec<_>> {
                let is = |p: &Place| node_in(d, p.0, &p.1).map(|n| (n.get("type").cloned(), n.get("name").cloned()));
                if *s == Selection::None { None } else { s.places().iter().map(is).collect() }
            };
            let count = |d: &Value| d.get("objects").and_then(Value::as_array).map_or(0, Vec::len);
            if let Some(after) = step.after {
                sel = Some(step.sel.there(&self.v));
                (other.sel, other.after) = (after, Some(step.sel));
            } else if count(&old) != count(&self.v) || of(&old, &self.sel) != of(&self.v, &self.sel) {
                sel = Some(if of(&self.v, &step.sel).is_some() { step.sel } else { Selection::None });
            }
            other.v = Some(old);
            self.touch();
            self.state = step.state;
            self.dirty = self.saved != Some(self.state);
        }
        self.last_edit = None;
        self.in_hand = false;
        (Back { what, picture: step.picture, scene, sel }, other)
    }

    fn name_of_step(&self, step: &Step) -> String {
        step.name.clone().or_else(|| change(step.v.as_ref()?, &self.v).map(|c| c.what)).unwrap_or_else(|| "an edit".into())
    }

    /// Whether anything came of a step (its scene is not the one in hand).
    fn did(&self, step: &Step) -> bool {
        step.v.as_ref() != Some(&self.v)
    }

    /// What undo would take back, and what redo would do again.
    pub fn undo_name(&self) -> Option<String> {
        let mut named = self.named.borrow_mut();
        match &*named {
            Some((version, steps, name)) if (*version, *steps) == (self.version, self.undo.len()) => name.clone(),
            _ => {
                // (the first that anything came of)
                let name = self.undo.iter().rev().find(|s| self.did(s)).map(|s| self.name_of_step(s));
                *named = Some((self.version, self.undo.len(), name.clone()));
                name
            }
        }
    }

    pub fn redo_name(&self) -> Option<String> {
        self.redo.last().and_then(|s| s.name.clone())
    }

    pub fn can_undo(&self) -> bool {
        self.undo.iter().rev().any(|s| self.did(s))
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    /// Removes the selected node or light; returns the selection to use next.
    pub fn delete(&mut self, sel: &Selection) -> Selection {
        match sel {
            Selection::Node { top, sub } if sub.is_empty() => {
                let Some(name) = self.node(*top, &[]).map(name_of) else { return Selection::None };
                self.step(format!("delete {name}"));
                self.array_mut("objects").remove(*top);
                self.touch();
                Selection::None
            }
            Selection::Node { top, sub } => {
                let (parent, last) = sub.split_at(sub.len() - 1);
                let Some(p) = self.node(*top, parent) else { return sel.clone() };
                // a combinator keeps at least one child; a modifier's only child cannot go
                let Some(kids) = p.get("children").and_then(Value::as_array) else { return sel.clone() };
                if kids.len() <= 1 || last[0] >= kids.len() {
                    return sel.clone();
                }
                let name = name_of(&kids[last[0]]);
                self.step(format!("delete {name}"));
                if let Some(kids) = self.node_mut(*top, parent).and_then(|p| p.get_mut("children")).and_then(Value::as_array_mut) {
                    kids.remove(last[0]);
                }
                self.touch();
                Selection::Node { top: *top, sub: parent.to_vec() }
            }
            _ => sel.clone(),
        }
    }

    /// Duplicates the selected top-level object or child; selects the copy.
    pub fn duplicate(&mut self, sel: &Selection, offset: [f64; 3]) -> Selection {
        match sel {
            Selection::Node { top, sub } => {
                let Some(mut copy) = self.node(*top, sub).cloned() else { return sel.clone() };
                let name = format!("duplicate {}", name_of(&copy));
                if let Some(o) = copy.as_object_mut() {
                    let p = o.get("position").and_then(as_vec3).unwrap_or([0.0; 3]);
                    o.insert("position".into(), vec3([p[0] + offset[0], p[1] + offset[1], p[2] + offset[2]]));
                    if let Some(Value::String(n)) = o.get("name").cloned() {
                        o.insert("name".into(), Value::String(format!("{n} copy")));
                    }
                }
                if sub.is_empty() {
                    self.step(name);
                    let objs = self.array_mut("objects");
                    objs.insert(top + 1, copy);
                    self.touch();
                    return Selection::Node { top: top + 1, sub: vec![] };
                }
                let (parent, last) = sub.split_at(sub.len() - 1);
                // (an only child, a modifier's or what an emitter sends out, has no sibling list)
                if self.node(*top, parent).and_then(|p| p.get("children")).is_none_or(|k| !k.is_array()) {
                    return sel.clone();
                }
                self.step(name);
                if let Some(kids) = self.node_mut(*top, parent).and_then(|p| p.get_mut("children")).and_then(Value::as_array_mut) {
                    kids.insert(last[0] + 1, copy);
                    self.touch();
                    let mut s = parent.to_vec();
                    s.push(last[0] + 1);
                    return Selection::Node { top: *top, sub: s };
                }
                sel.clone()
            }
            _ => sel.clone(),
        }
    }

    /// Adds a top-level object; selects it.
    pub fn add_object(&mut self, node: Value) -> Selection {
        self.step(format!("add {}", name_of(&node)));
        let objs = self.array_mut("objects");
        objs.push(node);
        let top = objs.len() - 1;
        self.touch();
        Selection::Node { top, sub: vec![] }
    }

    /// Adds `node` as a new child of the selected combinator; selects it.
    pub fn add_child(&mut self, top: usize, sub: &[usize], node: Value) -> Option<Selection> {
        let has_children = self.node(top, sub)?.get("children").is_some_and(Value::is_array);
        if !has_children {
            return None;
        }
        let to = name_of(self.node(top, sub)?);
        self.step(format!("add {} to {to}", name_of(&node)));
        let kids = self.node_mut(top, sub)?.get_mut("children")?.as_array_mut()?;
        kids.push(node);
        let k = kids.len() - 1;
        self.touch();
        let mut s = sub.to_vec();
        s.push(k);
        Some(Selection::Node { top, sub: s })
    }

    /// Wraps the selected node in a combinator or modifier of type `ty`: the
    /// node becomes its (first) child and keeps its place, transform and material.
    pub fn wrap(&mut self, top: usize, sub: &[usize], ty: &str) -> Option<Selection> {
        let info = super::schema::shape(ty)?;
        self.wrap_with(top, sub, serde_json::from_str(info.new).ok()?)
    }

    /// `wrap`, in the node `wrapper` (a modifier with its settings; its
    /// child is replaced by the node wrapped).
    pub fn wrap_with(&mut self, top: usize, sub: &[usize], mut wrapper: Value) -> Option<Selection> {
        let node = self.node(top, sub)?.clone();
        let w = wrapper.as_object_mut()?;
        let mut inner = node.clone();
        // the wrapper takes over the placement and the name
        let io = inner.as_object_mut()?;
        for key in ["position", "rotation", "scale", "name", "material", "shadow", "step", "bound", "friction", "bounce", "locked"] {
            if let Some(v) = io.remove(key) {
                w.insert(key.into(), v);
            }
        }
        if w.contains_key("children") {
            let mut kids = w.get("children").and_then(Value::as_array).cloned().unwrap_or_default();
            if kids.is_empty() {
                kids.push(inner);
            } else {
                kids[0] = inner;
            }
            w.insert("children".into(), Value::Array(kids));
        } else {
            w.insert("child".into(), inner);
        }
        let ty = wrapper.get("type").and_then(Value::as_str).unwrap_or("another").replace('_', " ");
        self.step(format!("wrap {} in {ty}", name_of(&node)));
        *self.node_mut(top, sub)? = wrapper;
        self.touch();
        Some(Selection::Node { top, sub: sub.to_vec() })
    }

    /// Moves top-level object `top` into group `group` (also top-level),
    /// where it stays where it is: its placement becomes the group's frame.
    /// (Named for the command, "Into group": it converts nothing.)
    #[allow(clippy::wrong_self_convention)]
    pub fn into_group(&mut self, top: usize, group: usize) -> Option<Selection> {
        let g = self.node(group, &[])?;
        if top == group || g.get("type").and_then(Value::as_str) != Some("group") {
            return None;
        }
        let gx = placement(g);
        let mut n = self.node(top, &[])?.clone();
        let (t, r, s) = placement(&n);
        let back = gx.1.transpose();
        set_placement(&mut n, (back.apply(t - gx.0) * (1.0 / gx.2), back.mul(r), s / gx.2));
        let to = name_of(self.node(group, &[])?);
        self.step(format!("put {} into {to}", name_of(&n)));
        self.array_mut("objects").remove(top);
        let g = if top < group { group - 1 } else { group };
        let kids = self.node_mut(g, &[])?.get_mut("children")?.as_array_mut()?;
        kids.push(n);
        let k = kids.len() - 1;
        self.touch();
        Some(Selection::Node { top: g, sub: vec![k] })
    }

    /// Takes group member `sub` of `objects[top]` out of its group, to a
    /// top-level object of its own right after the group, where it is (with
    /// the material and settings it had from its groups).
    pub fn out_of_group(&mut self, top: usize, sub: &[usize]) -> Option<Selection> {
        let (&k, parent) = sub.split_last()?;
        // every node on the way down is a group: their placements stack up
        let (mut t, mut r, mut s) = (Vec3::ZERO, Mat3::IDENTITY, 1.0f32);
        let mut inherited = Map::new();
        for depth in 0..sub.len() {
            let g = self.node(top, &sub[..depth])?;
            if g.get("type").and_then(Value::as_str) != Some("group") {
                return None;
            }
            let (gt, gr, gs) = placement(g);
            (t, r, s) = (t + r.apply(gt * s), r.mul(gr), s * gs);
            for key in ["material", "shadow", "friction", "bounce"] {
                if let Some(v) = g.get(key) {
                    inherited.insert(key.into(), v.clone());
                }
            }
        }
        let mut n = self.node(top, sub)?.clone();
        let (mt, mr, ms) = placement(&n);
        set_placement(&mut n, (t + r.apply(mt * s), r.mul(mr), s * ms));
        if let Some(o) = n.as_object_mut() {
            for (key, v) in inherited {
                o.entry(key).or_insert(v);
            }
        }
        self.step(format!("take {} out of its group", name_of(&n)));
        self.node_mut(top, parent)?.get_mut("children")?.as_array_mut()?.remove(k);
        self.array_mut("objects").insert(top + 1, n);
        self.touch();
        Some(Selection::Node { top: top + 1, sub: vec![] })
    }

    /// The object `by` places on from `sel` in the list, or for a part of
    /// one, among the parts it stands with: round from the last to the first.
    /// From nothing selected, the first or the last.
    pub fn along(&self, sel: &Selection, by: isize) -> Selection {
        let round = |i: usize, n: usize| (i as isize + by).rem_euclid(n.max(1) as isize) as usize;
        let n = self.objects().len();
        match sel {
            _ if n == 0 => Selection::None,
            // (from the one picked last)
            Selection::Several(places) => self.along(&places.last().map_or(Selection::None, |(top, sub)| Selection::Node { top: *top, sub: sub.clone() }), by),
            Selection::None => Selection::Node { top: if by < 0 { n - 1 } else { 0 }, sub: vec![] },
            Selection::Node { top, sub } => match sub.split_last() {
                None => Selection::Node { top: round(*top, n), sub: vec![] },
                Some((&k, parent)) => {
                    let parts = self.node(*top, parent).map_or(0, |p| children(p).len());
                    Selection::Node { top: *top, sub: [parent, &[round(k, parts)]].concat() }
                }
            },
        }
    }

    /// Saves to `path` (pretty JSON).
    pub fn save(&mut self, path: &std::path::Path) -> Result<(), String> {
        let text = serde_json::to_string_pretty(&self.v).map_err(|e| e.to_string())?;
        std::fs::write(path, text + "\n").map_err(|e| format!("{}: {e}", path.display()))?;
        self.set_unsaved(false);
        Ok(())
    }

    /// Saving wrote `keys` (the camera, the render settings): no edit of the
    /// scene, so no step takes it back.
    pub fn everywhere(&mut self, keys: &[&str]) {
        for step in self.undo.iter_mut().chain(&mut self.redo) {
            for k in keys {
                if let (Some(o), Some(now)) = (step.v.as_mut().and_then(Value::as_object_mut), self.v.get(*k)) {
                    o.insert(k.to_string(), now.clone());
                }
            }
        }
    }
}

/// The node of scene `d` at `sub` of its object `top`.
pub fn node_in<'a>(d: &'a Value, top: usize, sub: &[usize]) -> Option<&'a Value> {
    let mut n = d.get("objects")?.as_array()?.get(top)?;
    for &k in sub {
        n = child(n, k)?;
    }
    Some(n)
}

/// A node's position, rotation and scale.
fn placement(n: &Value) -> (Vec3, Mat3, f32) {
    let v = |key: &str| n.get(key).and_then(as_vec3).map(|a| Vec3::new(a[0] as f32, a[1] as f32, a[2] as f32));
    let s = n.get("scale").and_then(Value::as_f64).unwrap_or(1.0) as f32;
    (v("position").unwrap_or(Vec3::ZERO), v("rotation").map_or(Mat3::IDENTITY, |a| Mat3::euler_deg(a.to_array())), s)
}

/// Sets a node's position, rotation and scale (leaving out what is none).
fn set_placement(n: &mut Value, (t, r, s): (Vec3, Mat3, f32)) {
    let Some(o) = n.as_object_mut() else { return };
    o.insert("position".into(), vec3(t.to_array().map(f64::from)));
    let a = r.to_euler_deg().map(|v| (v as f64 * 100.0).round() / 100.0);
    if a.iter().all(|v| *v == 0.0) {
        o.remove("rotation");
    } else {
        o.insert("rotation".into(), vec3(a));
    }
    if (s - 1.0).abs() < 1e-5 {
        o.remove("scale");
    } else {
        o.insert("scale".into(), serde_json::json!((s as f64 * 1e4).round() / 1e4));
    }
}

/// Child `k` of a node: `children[k]`, or `child` for k = 0.
pub fn child(n: &Value, k: usize) -> Option<&Value> {
    if let Some(kids) = n.get("children").and_then(Value::as_array) {
        return kids.get(k);
    }
    if k == 0 { n.get("child").or_else(|| n.get("emit")) } else { None }
}

pub fn child_mut(n: &mut Value, k: usize) -> Option<&mut Value> {
    if n.get("children").is_some_and(Value::is_array) {
        return n.get_mut("children")?.as_array_mut()?.get_mut(k);
    }
    if k == 0 {
        if n.get("child").is_some() { n.get_mut("child") } else { n.get_mut("emit") }
    } else {
        None
    }
}

/// The children of a node, in order.
pub fn children(n: &Value) -> Vec<&Value> {
    if let Some(kids) = n.get("children").and_then(Value::as_array) {
        return kids.iter().collect();
    }
    // (an emitter's emitted object shows as its child)
    n.get("child").or_else(|| n.get("emit")).into_iter().collect()
}

pub fn as_vec3(v: &Value) -> Option<[f64; 3]> {
    let a = v.as_array()?;
    if a.len() != 3 {
        return None;
    }
    Some([a[0].as_f64()?, a[1].as_f64()?, a[2].as_f64()?])
}

pub fn vec3(a: [f64; 3]) -> Value {
    let r = |x: f64| (x * 1e4).round() / 1e4;
    serde_json::json!([r(a[0]), r(a[1]), r(a[2])])
}

/// A node's label: its name, or its type.
pub fn label(n: &Value) -> String {
    let ty = n.get("type").and_then(Value::as_str).unwrap_or("?");
    match n.get("name").and_then(Value::as_str) {
        Some(name) => format!("{name}  ({ty})"),
        None => ty.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Every change gives the document a new version, and no two documents
    /// ever share one (a scene opened after another at version 1 was taken
    /// for it: not compiled, the inspector's cache kept).
    #[test]
    fn versions_are_never_reused() {
        let (mut a, b) = (Doc::new(json!({})), Doc::new(json!({})));
        assert_ne!(a.version, b.version);
        let before = a.version;
        a.touch();
        assert!(a.version > before && a.version != b.version);
        a.checkpoint(true);
        a.v = json!({ "objects": [] });
        a.touch();
        let edited = a.version;
        assert!(a.undo(&Settings::default()).is_some() && a.version > edited, "undo is a change too");
    }

    /// Into a turned, scaled group and out again: it stays where it was.
    #[test]
    fn into_and_out_of_a_group() {
        let mut d = Doc::new(json!({ "objects": [
            { "type": "sphere", "radius": 1, "position": [3, 1, -2], "rotation": [0, 30, 0], "scale": 1.5 },
            { "type": "group", "position": [10, 0, 0], "rotation": [0, 90, 0], "scale": 2, "material": "red", "children": [] }
        ]}));
        let sel = d.into_group(0, 1).expect("moved in");
        assert_eq!(sel, Selection::Node { top: 0, sub: vec![0] });
        assert_eq!(d.objects().len(), 1);
        let local = d.node(0, &[0]).unwrap().clone();
        assert!((local["scale"].as_f64().unwrap() - 0.75).abs() < 1e-4, "{local}");
        let sel = d.out_of_group(0, &[0]).expect("moved out");
        assert_eq!(sel, Selection::Node { top: 1, sub: vec![] });
        let n = d.node(1, &[]).unwrap();
        let p = as_vec3(&n["position"]).unwrap();
        assert!((p[0] - 3.0).abs() < 1e-3 && (p[1] - 1.0).abs() < 1e-3 && (p[2] + 2.0).abs() < 1e-3, "{n}");
        let r = as_vec3(&n["rotation"]).unwrap();
        assert!(r[0].abs() < 0.02 && (r[1] - 30.0).abs() < 0.02 && r[2].abs() < 0.02, "{n}");
        assert!((n["scale"].as_f64().unwrap() - 1.5).abs() < 1e-4);
        // it keeps the group's material, which it had while in it
        assert_eq!(n["material"], json!("red"));
        // only a group's members come out
        assert!(d.out_of_group(0, &[]).is_none());
    }

    /// Several are a list of at least two places, each once, the last one
    /// picked in hand; one alone is what it always was.
    #[test]
    fn a_selection_of_several() {
        let node = |top| Selection::Node { top, sub: vec![] };
        assert_eq!(Selection::of(vec![]), Selection::None);
        assert_eq!(Selection::of(vec![(3, vec![])]), node(3));
        assert_eq!(Selection::of(vec![(3, vec![]), (3, vec![])]), node(3));
        let two = node(3).toggled((1, vec![0]));
        assert_eq!(two, Selection::Several(vec![(3, vec![]), (1, vec![0])]));
        assert_eq!((two.last(), two.several()), (Some((1, vec![0])), true));
        assert!(two.has(1, &[0]) && two.has(3, &[]) && !two.has(1, &[]));
        assert_eq!(two.toggled((1, vec![0])), node(3));
        assert_eq!(node(3).toggled((3, vec![])), Selection::None);
        assert_eq!(Selection::None.toggled((3, vec![])), node(3));
        // of a scene that has changed elsewhere, those still there
        let d = json!({ "objects": [{ "type": "sphere" }, { "type": "group", "children": [{ "type": "box" }] }] });
        assert_eq!(two.there(&d), Selection::Node { top: 1, sub: vec![0] });
        assert_eq!(node(7).there(&d), Selection::None);
        assert_eq!(node(1).there(&d), node(1));
    }

    /// Presses of a key on several are one step; undone and redone, what was
    /// selected before and after is again.
    #[test]
    fn a_step_of_several_brings_its_selection_back() {
        let s = Settings::default();
        let mut d = ball_and_box();
        let first = d.v.clone();
        let both = Selection::of(vec![(0, vec![]), (1, vec![])]);
        for x in 1..4 {
            let mut v = d.v.clone();
            v["objects"][0]["position"] = json!([x, 0, 0]);
            d.put_more("move 2 objects".into(), v, &both);
        }
        let moved = d.v.clone();
        let mut v = d.v.clone();
        v["objects"].as_array_mut().unwrap().pop();
        let ball = Selection::Node { top: 0, sub: vec![] };
        d.put("delete box".into(), v.clone(), &both, &ball);
        // (what changes nothing is no step)
        d.put("nothing".into(), v, &ball, &both);
        for _ in 0..2 {
            // (whatever is selected as it is asked for)
            d.frame(None, &Selection::None);
            assert_eq!((d.undo(&s).unwrap().sel, &d.v), (Some(both.clone()), &moved));
            assert_eq!((d.undo(&s).unwrap().sel, &d.v), (Some(both.clone()), &first));
            assert!(d.undo(&s).is_none());
            assert_eq!((d.redo(&s).unwrap().sel, &d.v), (Some(both.clone()), &moved));
            assert_eq!((d.redo(&s).unwrap().sel, d.v["objects"].as_array().unwrap().len()), (Some(ball.clone()), 1));
        }
    }

    fn ball_and_box() -> Doc {
        Doc::new(json!({ "objects": [{ "type": "sphere", "name": "ball", "radius": 1 }, { "type": "box", "size": [1, 1, 1] }] }))
    }

    fn set(d: &mut Doc, top: usize, key: &str, v: Value) {
        d.checkpoint(false);
        d.node_mut(top, &[]).unwrap()[key] = v;
        d.touch();
    }

    /// Everything undone, by name, the last first.
    fn undone(d: &mut Doc) -> Vec<String> {
        std::iter::from_fn(|| {
            let name = d.undo_name();
            let back = d.undo(&Settings::default()).map(|b| b.what);
            assert_eq!(name, back, "the menu names the step that goes");
            back
        })
        .collect()
    }

    /// A drag is one step however slow it is, and two sliders are two steps
    /// however quick one is on the other. (Steps were told apart by the time
    /// between edits alone: half a second.)
    #[test]
    fn a_step_is_what_was_done_not_how_fast() {
        let none = Selection::None;
        let mut d = ball_and_box();
        // two fields changed at once, by keys or a script
        set(&mut d, 0, "radius", json!(2));
        set(&mut d, 1, "size", json!([2, 1, 1]));
        // and one of them again and again
        set(&mut d, 1, "size", json!([3, 1, 1]));
        set(&mut d, 1, "size", json!([4, 1, 1]));
        assert_eq!(undone(&mut d), ["size of box", "radius of ball"]);
        // a slider held still for a while in the middle of its drag
        d.frame(Some(1), &none);
        set(&mut d, 0, "radius", json!(3));
        d.last_edit = Instant::now().checked_sub(std::time::Duration::from_secs(5));
        set(&mut d, 0, "radius", json!(4));
        // (let go, it may still change in that frame)
        d.frame(None, &none);
        d.last_edit = Instant::now().checked_sub(std::time::Duration::from_secs(5));
        set(&mut d, 0, "radius", json!(5));
        d.frame(None, &none);
        d.frame(None, &none);
        d.last_edit = Instant::now().checked_sub(std::time::Duration::from_secs(5));
        d.frame(Some(1), &none);
        set(&mut d, 0, "radius", json!(6));
        assert_eq!(d.undo(&Settings::default()).unwrap().what, "radius of ball");
        assert_eq!(d.node(0, &[]).unwrap()["radius"], json!(5));
        d.undo(&Settings::default()).unwrap();
        assert_eq!(d.node(0, &[]).unwrap()["radius"], json!(1));
        assert!(!d.can_undo());
    }

    /// A step nothing came of is passed over, and a scene undone back to
    /// what its file holds has nothing unsaved; done again, it has.
    #[test]
    fn undone_to_the_file_nothing_is_unsaved() {
        let s = Settings::default();
        let mut d = ball_and_box();
        d.add_object(json!({ "type": "torus" }));
        // (a handle pressed and let go)
        d.checkpoint(true);
        assert!(d.dirty);
        assert_eq!(d.undo_name().as_deref(), Some("add torus"));
        assert_eq!(d.undo(&s).unwrap().what, "add torus");
        assert!(!d.dirty && d.undo(&s).is_none());
        assert_eq!(d.redo_name().as_deref(), Some("add torus"));
        d.redo(&s).unwrap();
        assert!(d.dirty);
        // saved now, with a camera: that is the file, and undo leaves the camera
        d.v["camera"] = json!({ "fov": 40 });
        d.touch();
        d.everywhere(&["camera", "render"]);
        d.set_unsaved(false);
        assert_eq!(d.undo(&s).unwrap().what, "add torus");
        assert!(d.dirty && d.v["camera"]["fov"] == json!(40));
        d.redo(&s).unwrap();
        assert!(!d.dirty);
        // edits recovered are unsaved, undone or not
        let mut d = ball_and_box();
        d.set_unsaved(true);
        set(&mut d, 0, "radius", json!(2));
        d.undo(&s).unwrap();
        assert!(d.dirty);
    }

    /// A look is a step among the scene's: undone, it gives the picture's
    /// settings back and leaves the scene, and whether it is saved, alone.
    #[test]
    fn the_pictures_steps_are_between_the_scenes() {
        let bright = |x: f32| Settings { exposure: x, ..Settings::default() };
        let mut d = ball_and_box();
        set(&mut d, 0, "radius", json!(2));
        d.set_unsaved(false);
        let version = d.version;
        d.picture("look golden", bright(1.0));
        d.picture("exposure", bright(2.0));
        d.picture("exposure", bright(2.5));
        assert!(!d.dirty && d.version == version);
        let b = d.undo(&bright(3.0)).unwrap();
        assert_eq!((b.what.as_str(), b.scene, b.picture.unwrap().exposure), ("exposure", false, 2.0));
        let b = d.undo(&bright(2.0)).unwrap();
        assert_eq!((b.what.as_str(), b.picture.unwrap().exposure), ("look golden", 1.0));
        assert!(!d.dirty && d.version == version);
        let b = d.redo(&bright(1.0)).unwrap();
        assert_eq!(b.picture.unwrap().exposure, 2.0);
        d.undo(&bright(2.0)).unwrap();
        let b = d.undo(&bright(1.0)).unwrap();
        assert!(b.scene && b.picture.is_none() && b.what == "radius of ball");
    }

    #[test]
    fn the_list_is_walked_by_keys() {
        let at = |top: usize, sub: &[usize]| Selection::Node { top, sub: sub.to_vec() };
        let d = Doc::new(json!({ "objects": [{ "type": "sphere" }, { "type": "union", "children": [{ "type": "box" }, { "type": "cone" }, { "type": "torus" }] }] }));
        assert_eq!((d.along(&Selection::None, 1), d.along(&Selection::None, -1)), (at(0, &[]), at(1, &[])));
        assert_eq!((d.along(&at(0, &[]), 1), d.along(&at(1, &[]), 1), d.along(&at(0, &[]), -1)), (at(1, &[]), at(0, &[]), at(1, &[])));
        assert_eq!((d.along(&at(1, &[2]), 1), d.along(&at(1, &[1]), -1)), (at(1, &[0]), at(1, &[0])));
        assert_eq!(Doc::new(json!({})).along(&Selection::None, 1), Selection::None);
    }

    /// Undo of what added or took out an object selects what was selected
    /// then: the place in the list may be another object's now. (Undo of a
    /// Duplicate left the next object in the list selected, for Delete to
    /// take.) Undo of a setting leaves the selection alone.
    #[test]
    fn undo_never_selects_another_object() {
        let (s, none) = (Settings::default(), Selection::None);
        let at = |top: usize| Selection::Node { top, sub: vec![] };
        let mut d = ball_and_box();
        d.frame(None, &at(0));
        let copy = d.duplicate(&at(0), [0.0; 3]);
        assert_eq!(copy, at(1));
        d.frame(None, &copy);
        let b = d.undo(&s).unwrap();
        assert_eq!((b.what.as_str(), b.sel), ("duplicate ball", Some(at(0))));
        d.frame(None, &at(0));
        assert_eq!(d.redo(&s).unwrap().sel, Some(at(1)));
        d.undo(&s).unwrap();
        // deleted, then brought back: selected again
        d.frame(None, &at(1));
        assert_eq!(d.delete(&at(1)), none);
        d.frame(None, &none);
        let b = d.undo(&s).unwrap();
        assert_eq!((b.what.as_str(), b.sel), ("delete box", Some(at(1))));
        // a setting of the ball undone with the box selected
        d.frame(None, &at(0));
        set(&mut d, 0, "radius", json!(9));
        d.frame(None, &at(1));
        assert_eq!(d.undo(&s).unwrap().sel, None);
    }
}

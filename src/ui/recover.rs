//! Unsaved edits, kept: a scene with edits not yet saved is written once a
//! minute, and as the window closes, to a file of its own beside the
//! preferences, so that a window closed, a crash or a power cut loses a
//! minute's work at most. The scene's file is never touched. The next time
//! the scene is opened, what was kept is offered (File > Recover unsaved
//! edits); saving the scene, or giving its edits up, removes it. Nothing
//! else does.
//!
//! A copy is `SCENE.RUN.json` in `dir`. SCENE is the scene's file, by its
//! name and a number for its whole path; or for a scene that has no file yet
//! `new.` and a number of its own, which stays with it when it is recovered
//! (the name it shows is any new scene's, and once was all that told them
//! apart: saving one removed another's copy). RUN is who wrote it: a time
//! the scene was in hand. Only that one writes it, so none goes over
//! another's; and it has the file locked for as long, which ends with the
//! program however that ends. What is not locked was left, and is offered.
//! (Older builds wrote `SCENE.json` and `SCENE.kept.json`: offered too.)
//!
//! With a look on that the scene's file does not have, a copy has a file
//! beside it that ends in `.look` (looks.rs): what was under it, which a
//! scene's file has no field for.

use std::fs::{File, TryLockError};
use std::io::Write;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, SystemTime};

/// How long edits may go without being kept, seconds.
pub const EVERY: f32 = 60.0;

/// Parts of a copy that a write cut short has left are removed after this
/// long, when the viewer starts. (Not the copies: a scene that has no file is
/// nowhere else.)
pub const KEEP: Duration = Duration::from_secs(30 * 24 * 3600);

/// A copy that was left, and when it was written.
pub type Kept = (PathBuf, SystemTime);

/// What the copies of scenes that have no file begin with. (No scene's file
/// gives such a name: `name` ends in its number.)
const NEW: &str = "new.";

/// Where the files are: beside the preferences ($XDG_CONFIG_HOME/ray/recover).
pub fn dir() -> PathBuf {
    super::config::Config::path().parent().map_or_else(|| PathBuf::from("recover"), |p| p.join("recover"))
}

/// The scene's file name without its ending, as a file name's part, and a
/// number for its whole path (two scenes of one name in different folders
/// keep their edits apart).
fn name(scene: &Path) -> String {
    let whole = std::fs::canonicalize(scene).or_else(|_| std::path::absolute(scene)).unwrap_or_else(|_| scene.to_path_buf());
    // (FNV-1a: the same number in every build, which the standard hasher does not promise)
    let hash = whole.to_string_lossy().bytes().fold(0x811c_9dc5u32, |h, b| (h ^ b as u32).wrapping_mul(0x0100_0193));
    let stem: String = scene.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default().chars().map(|c| if c.is_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).take(60).collect();
    format!("{}-{hash:08x}", if stem.is_empty() { "scene" } else { &stem })
}

/// A number that no other scene or run has, of whatever program or day.
fn number() -> String {
    static N: AtomicU32 = AtomicU32::new(0);
    let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_nanos() as u64);
    format!("{now:x}-{:x}-{:x}", std::process::id(), N.fetch_add(1, Ordering::Relaxed))
}

/// Whether a copy of this name is one that older builds made of a new scene:
/// by the name it showed (untitled, untitled 2...), as of a file.
fn old_new(name: &str) -> bool {
    let number = |t: &str, n: usize, digit: fn(&char) -> bool| t.len() >= n && t.chars().all(|c| digit(&c));
    name.strip_suffix(".json").map(|n| n.strip_suffix(".kept").unwrap_or(n)).and_then(|n| n.strip_prefix("untitled")).and_then(|n| n.rsplit_once('-')).is_some_and(|(nth, hash)| {
        hash.len() == 8 && number(hash, 8, char::is_ascii_hexdigit) && (nth.is_empty() || nth.strip_prefix('_').is_some_and(|k| number(k, 1, char::is_ascii_digit)))
    })
}

fn file_name(p: &Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

/// What is kept with the copy at `copy` and has no place in it.
pub fn beside(copy: &Path) -> PathBuf {
    copy.with_extension("look")
}

fn remove(file: &Path) {
    let _ = std::fs::remove_file(file);
}

/// A copy goes, and what is beside it.
fn erase(copy: &Path) {
    remove(copy);
    remove(&beside(copy));
}

/// Writes `text` beside the file `to`, then renames it to that: whole or not
/// at all, and locked before it is there. The lock is the file returned.
fn put(to: &Path, text: &str) -> std::io::Result<File> {
    static N: AtomicU32 = AtomicU32::new(0);
    let part = to.with_extension(format!("part-{}-{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed)));
    let write = || {
        let mut f = File::create(&part)?;
        // (a file system without locks: as it was before there were any)
        let _ = f.try_lock();
        f.write_all(text.as_bytes())?;
        std::fs::rename(&part, to)?;
        Ok(f)
    };
    write().inspect_err(|_| remove(&part))
}

/// Whether the file open as `f` is still the one at `at` (its owner puts a
/// new one there each time it writes).
fn is_at(f: &File, at: &Path) -> bool {
    f.metadata().is_ok_and(|a| std::fs::metadata(at).is_ok_and(|b| (a.dev(), a.ino()) == (b.dev(), b.ino())))
}

/// Whether the copy at `at` was left: no run has it in hand.
fn was_left(at: &Path) -> bool {
    // (a shared lock: two that look at once do not hide it from each other)
    File::open(at).is_ok_and(|f| !matches!(f.try_lock_shared(), Err(TryLockError::WouldBlock)) && is_at(&f, at))
}

/// The copy at `at`, if it was left, for as long as the file returned is.
fn claim(at: &Path) -> Option<File> {
    for _ in 0..5 {
        let f = File::open(at).ok()?;
        match f.try_lock() {
            // (perhaps by one that only looks, which takes no time)
            Err(TryLockError::WouldBlock) => std::thread::sleep(Duration::from_millis(2)),
            _ => return is_at(&f, at).then_some(f),
        }
    }
    None
}

/// The copies in `dir` that were left and whose names are `wanted`, the
/// newest first.
fn copies(dir: &Path, wanted: impl Fn(&str) -> bool) -> Vec<Kept> {
    let files = std::fs::read_dir(dir).into_iter().flatten().flatten();
    let mut all: Vec<Kept> = files
        .filter(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            name.ends_with(".json") && wanted(&name) && was_left(&e.path())
        })
        .filter_map(|e| Some((e.path(), e.metadata().and_then(|m| m.modified()).ok()?)))
        .collect();
    all.sort_by(|a, b| (b.1, &b.0).cmp(&(a.1, &a.0)));
    all
}

/// The scenes left without ever having had a file, the latest first.
pub fn new_scenes(dir: &Path) -> Vec<Kept> {
    copies(dir, |n| n.starts_with(NEW) || old_new(n))
}

/// This run's copy of the scene in hand. (Written on a thread: the thread
/// has a clone.)
#[derive(Clone)]
pub struct Mine {
    at: PathBuf,
    written: Arc<Mutex<Written>>,
}

#[derive(Default)]
struct Written {
    /// the copy, locked
    lock: Option<File>,
    /// which write it is of, counted from 1
    nth: u64,
    /// the edits are saved or given up: nothing more is written
    over: bool,
}

impl Mine {
    fn new(dir: &Path, key: &str) -> Mine {
        Mine { at: dir.join(format!("{key}.{}.json", number())), written: Default::default() }
    }

    fn written(&self) -> MutexGuard<'_, Written> {
        self.written.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The `nth` write: `text`, the scene as it is with its unsaved edits,
    /// and `look` beside it. One that comes after a later one, or once the
    /// edits are saved or given up, writes nothing.
    pub fn write(&self, nth: u64, text: &str, look: Option<&str>) -> std::io::Result<()> {
        let mut w = self.written();
        if w.over || nth <= w.nth {
            return Ok(());
        }
        if let Some(dir) = self.at.parent() {
            std::fs::create_dir_all(dir)?;
        }
        // (the look first: a copy is never without the one it had)
        match look {
            Some(look) => drop(put(&beside(&self.at), look)?),
            None => remove(&beside(&self.at)),
        }
        w.lock = Some(put(&self.at, text)?);
        w.nth = nth;
        Ok(())
    }

    fn forget(&self) {
        let mut w = self.written();
        w.over = true;
        if w.lock.take().is_some() {
            erase(&self.at);
        }
    }
}

/// The scene in hand, as far as its unsaved edits go: which copies are of
/// it. Dropped, its copies are left for another time.
pub struct Held {
    dir: PathBuf,
    /// what the names of its copies begin with, up to the run's number
    key: String,
    mine: Mine,
    /// the copy it was recovered from: in hand with it, and there until the
    /// scene is saved
    from: Option<(PathBuf, File)>,
}

impl Default for Held {
    fn default() -> Held {
        Held::new(&dir())
    }
}

impl Held {
    fn with_key(dir: &Path, key: String) -> Held {
        Held { dir: dir.to_path_buf(), mine: Mine::new(dir, &key), key, from: None }
    }

    /// The scene of the file `scene`.
    pub fn of(dir: &Path, scene: &Path) -> Held {
        Held::with_key(dir, name(scene))
    }

    /// A scene that has no file, unlike any other.
    pub fn new(dir: &Path) -> Held {
        Held::with_key(dir, format!("{NEW}{}", number()))
    }

    /// Whether it has no file.
    pub fn unnamed(&self) -> bool {
        self.key.starts_with(NEW)
    }

    /// Where this run writes its copy.
    pub fn mine(&self) -> Mine {
        self.mine.clone()
    }

    /// Whether the scene as it was at this run's `nth` write is kept: it is
    /// done, and there. (Before the first: as it was opened, which is what
    /// the copy it was recovered from has, if it was.)
    pub fn has(&self, nth: u64) -> bool {
        if nth == 0 {
            return self.from.as_ref().is_none_or(|f| f.0.exists());
        }
        let w = self.mine.written();
        w.nth == nth && self.mine.at.exists()
    }

    /// What was left of it, the newest first. Of a scene that has no file:
    /// of all such scenes, there being nothing else to find them by.
    pub fn left(&self) -> Vec<Kept> {
        let mut all = if self.unnamed() { new_scenes(&self.dir) } else { copies(&self.dir, |n| n.strip_prefix(&self.key).is_some_and(|n| n.starts_with('.'))) };
        // (locked, but for a file system without locks)
        all.retain(|k| k.0 != self.mine.at && self.from.as_ref().is_none_or(|f| f.0 != k.0));
        all
    }

    /// The scene of `copy`, one of those left, to go on with, and where the
    /// copy is then.
    pub fn take_up(&mut self, copy: &Path) -> Result<(Held, PathBuf), String> {
        let lock = match self.from.take_if(|f| f.0 == copy) {
            Some((_, lock)) => lock,
            None => claim(copy).ok_or("it is open in another ray, or gone")?,
        };
        let name = file_name(copy);
        let mut at = copy.to_path_buf();
        let mut held = if name.strip_prefix(&self.key).is_some_and(|n| n.starts_with('.')) {
            Held::with_key(&self.dir, self.key.clone())
        } else if name.starts_with(NEW) {
            Held::with_key(&self.dir, name.splitn(3, '.').take(2).collect::<Vec<_>>().join("."))
        } else {
            // (an older build's, under a name that others had too: from now
            // on it is known as itself)
            let held = Held::new(&self.dir);
            let to = Mine::new(&self.dir, &held.key).at;
            if std::fs::rename(copy, &to).is_ok() {
                let _ = std::fs::rename(beside(copy), beside(&to));
                at = to;
            }
            held
        };
        held.from = Some((at.clone(), lock));
        Ok((held, at))
    }

    /// The scene is saved, as the file `to`: that is the scene in hand now,
    /// and nothing is kept of its edits, this run's or an earlier one's. What
    /// was left of a scene whose file it went over stays: that was another.
    pub fn saved(&mut self, to: &Path) {
        self.mine.forget();
        if let Some((copy, _lock)) = self.from.take() {
            erase(&copy);
        }
        let key = name(to);
        if self.unnamed() || key == self.key {
            let of_it = format!("{}.", self.key);
            // (older builds' new scenes, which may have had this file's name)
            for (copy, _) in copies(&self.dir, |n| n.starts_with(&of_it) && !old_new(n)) {
                self.discard(&copy);
            }
        }
        *self = Held::with_key(&self.dir, key);
    }

    /// This run's edits are gone (undone, or given up for the file's scene):
    /// its copy goes. What was left before stays until it is discarded or
    /// the scene is saved.
    pub fn forget(&mut self) {
        self.mine.forget();
        self.mine = Mine::new(&self.dir, &self.key);
    }

    /// The scene in hand is the file's again, not the one recovered.
    pub fn given_up(&mut self) {
        self.forget();
        self.from = None;
    }

    /// A copy that was left is not wanted. Whether it is gone (not while
    /// another run has it in hand).
    pub fn discard(&mut self, copy: &Path) -> bool {
        let lock = self.from.take_if(|f| f.0 == copy).map(|f| f.1).or_else(|| claim(copy));
        if lock.is_some() {
            erase(copy);
        }
        lock.is_some()
    }
}

/// Removes the parts that writes cut short have left in `dir`, longer ago
/// than `age`. How many went.
pub fn prune(dir: &Path, age: Duration) -> usize {
    let Ok(entries) = std::fs::read_dir(dir) else { return 0 };
    let now = SystemTime::now();
    entries
        .flatten()
        .filter(|e| {
            let at = e.path();
            // (what was beside a copy, without it, is such a part too)
            let part = file_name(&at).contains(".part-") || (at.extension().is_some_and(|x| x == "look") && !at.with_extension("json").exists());
            let old = e.metadata().and_then(|m| m.modified()).is_ok_and(|t| now.duration_since(t).is_ok_and(|d| d > age));
            part && old && e.file_type().is_ok_and(|t| t.is_file()) && std::fs::remove_file(at).is_ok()
        })
        .count()
}

/// How long ago `when` was, in words: "3 minutes ago", "yesterday".
pub fn ago(when: SystemTime) -> String {
    let secs = SystemTime::now().duration_since(when).map_or(0, |d| d.as_secs());
    let some = |n: u64, what: &str| format!("{n} {what}{} ago", if n == 1 { "" } else { "s" });
    match secs {
        0..=89 => "a minute ago".to_string(),
        90..=5399 => some((secs + 30) / 60, "minute"),
        5400..=129_599 => some((secs + 1800) / 3600, "hour"),
        _ => some((secs + 43_200) / 86_400, "day"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(what: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ray-test-{}-{what}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// The scene in `held` is edited and kept as `text`.
    fn edit(held: &Held, nth: u64, text: &str) {
        held.mine().write(nth, text, None).unwrap();
    }

    fn texts(left: Vec<Kept>) -> Vec<String> {
        left.iter().map(|k| std::fs::read_to_string(&k.0).unwrap()).collect()
    }

    /// (sorted: copies written within one tick of the clock are in no order)
    fn new_ones(dir: &Path) -> Vec<String> {
        let mut t = texts(new_scenes(dir));
        t.sort();
        t
    }

    /// A scene with a file: its unsaved edits are offered when it is opened
    /// again, and until it is saved; another run's never go over them; two
    /// scenes of one name do not share them.
    #[test]
    fn edits_are_kept_until_the_scene_is_saved() {
        let dir = temp("recover");
        let (a, b) = (Path::new("/somewhere/scenes/my scene.json"), Path::new("/elsewhere/my scene.json"));
        let mut run = Held::of(&dir, a);
        assert!(run.left().is_empty() && run.has(0) && !run.unnamed());
        edit(&run, 1, "one");
        edit(&run, 2, "two");
        assert!(run.has(2) && !run.has(1) && run.left().is_empty(), "its own is not offered to itself");
        assert!(file_name(&run.mine.at).starts_with("my_scene-"));
        drop(run);
        // opened again: offered, and still there when edited anew and left
        run = Held::of(&dir, a);
        assert_eq!(texts(run.left()), ["two"]);
        assert!(Held::of(&dir, b).left().is_empty(), "the same name in another folder");
        edit(&run, 1, "three");
        drop(run);
        run = Held::of(&dir, a);
        let mut left = texts(run.left());
        left.sort();
        assert_eq!(left, ["three", "two"]);
        // the edits of this run given up: what was left stays
        edit(&run, 1, "four");
        run.forget();
        assert_eq!(run.left().len(), 2);
        // recovered, and given up for the file's scene: still there
        let copy = run.left().into_iter().find(|k| texts(vec![k.clone()]) == ["three"]).unwrap().0;
        let (mut run, at) = run.take_up(&copy).unwrap();
        assert!(at == copy && run.has(0) && texts(run.left()) == ["two"]);
        run.given_up();
        assert_eq!(run.left().len(), 2);
        // not wanted: that one goes
        assert!(run.discard(&copy) && !run.discard(&copy));
        assert_eq!(texts(run.left()), ["two"]);
        // saved: nothing left
        edit(&run, 1, "five");
        run.saved(a);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0, "no parts left behind");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// New scenes, one after another, all showing one name. However one is
    /// saved, the others are there. (They shared a copy by that name.)
    #[test]
    fn a_new_scene_saved_takes_no_other_with_it() {
        let dir = temp("new");
        let named = |n: &str| dir.join("scenes").join(n);
        let a = Held::new(&dir);
        edit(&a, 1, "a");
        drop(a);
        // saved as the very name the first showed
        let mut b = Held::new(&dir);
        assert_eq!(texts(b.left()), ["a"]);
        edit(&b, 1, "b");
        b.saved(&named("untitled.json"));
        assert!(!b.unnamed() && b.left().is_empty());
        assert_eq!(new_ones(&dir), ["a"]);
        // and again, as that file: still the other's is not this one's
        edit(&b, 1, "b again");
        b.saved(&named("untitled.json"));
        drop(b);
        assert_eq!(new_ones(&dir), ["a"]);
        // kept for a while, then saved under another name: not offered again
        let mut c = Held::new(&dir);
        edit(&c, 1, "c");
        c.saved(&named("house.json"));
        drop(c);
        assert_eq!(new_ones(&dir), ["a"]);
        // left unsaved: both are there
        let d = Held::new(&dir);
        edit(&d, 1, "d");
        drop(d);
        assert_eq!(new_ones(&dir), ["a", "d"]);
        // one recovered, edited, left and recovered again is one scene:
        // saved, all of its copies go
        let mut e = Held::new(&dir);
        for text in ["a+", "a++"] {
            // (left, and begun again: what is in hand is not offered)
            e = Held::new(&dir);
            let copy = e.left().into_iter().find(|k| texts(vec![k.clone()])[0].starts_with('a')).unwrap().0;
            e = e.take_up(&copy).unwrap().0;
            edit(&e, 1, text);
        }
        e.saved(&named("a.json"));
        assert_eq!(new_ones(&dir), ["d"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A scene saved over another's file, or under another name: what was
    /// left of that other, or of the file it was, is not of this one.
    #[test]
    fn a_save_as_leaves_the_other_scenes_edits() {
        let dir = temp("save-as");
        let (a, b) = (dir.join("a.json"), dir.join("b.json"));
        for (scene, text) in [(&a, "a"), (&b, "b")] {
            edit(&Held::of(&dir, scene), 1, text);
        }
        let mut run = Held::of(&dir, &a);
        edit(&run, 1, "a now");
        run.saved(&b);
        assert_eq!(texts(run.left()), ["b"], "offered with the file it went over");
        assert_eq!(texts(Held::of(&dir, &a).left()), ["a"], "what this run did to a is saved");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Two programs at once, each with a scene of its own in hand: neither
    /// is offered, takes, discards or by a save removes the other's.
    #[test]
    fn two_programs_leave_each_others_copies() {
        let dir = temp("two");
        let one = Held::new(&dir);
        edit(&one, 1, "one");
        // the other begins new scenes, and saves one as the name both show
        let mut two = Held::new(&dir);
        assert!(two.left().is_empty());
        assert!(two.take_up(&one.mine.at).is_err() && !two.discard(&one.mine.at));
        edit(&two, 1, "two");
        two.saved(&dir.join("untitled.json"));
        // the first ends with nothing done since: it is there
        assert!(one.has(1));
        drop(one);
        let mut two = Held::new(&dir);
        let copy = two.left()[0].0.clone();
        // recovered by one of them, it is not there for the other
        let three = Held::new(&dir);
        let (two, _) = two.take_up(&copy).unwrap();
        assert!(three.left().is_empty());
        drop(two);
        assert_eq!(texts(three.left()), ["one"]);
        // the same file open in both: a save by one leaves the other's edits
        let scene = dir.join("scene.json");
        let (mut p, q) = (Held::of(&dir, &scene), Held::of(&dir, &scene));
        edit(&p, 1, "p");
        edit(&q, 1, "q");
        p.saved(&scene);
        assert!(q.has(1));
        drop(q);
        assert_eq!(texts(p.left()), ["q"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// What older builds kept is offered: two copies a scene, a new scene's
    /// under the name it showed, where two of them may be two scenes. Those
    /// are not removed with a file that has the name since.
    #[test]
    fn older_builds_copies_are_offered() {
        let dir = temp("older");
        let (scene, untitled) = (Path::new("/somewhere/a.json"), dir.join("untitled.json"));
        for (at, text) in [(scene, "a"), (&untitled, "new"), (&dir.join("untitled 2.json"), "new 2")] {
            std::fs::write(dir.join(format!("{}.json", name(at))), text).unwrap();
            std::fs::write(dir.join(format!("{}.kept.json", name(at))), format!("{text}, earlier")).unwrap();
        }
        std::fs::write(beside(&dir.join(format!("{}.kept.json", name(&untitled)))), "noir").unwrap();
        let mut a = Held::of(&dir, scene);
        assert_eq!(a.left().len(), 2);
        a.saved(scene);
        assert!(a.left().is_empty());
        let all = ["new", "new 2", "new 2, earlier", "new, earlier"];
        assert_eq!(new_ones(&dir), all);
        // a file of that name is saved, twice
        let mut b = Held::new(&dir);
        b.saved(&untitled);
        assert_eq!(b.left().len(), 2, "with that file open they are offered as well");
        b.saved(&untitled);
        assert_eq!(new_ones(&dir), all);
        // one taken up is a scene of its own, its look with it: saved, it
        // alone goes
        let mut c = Held::new(&dir);
        let copy = c.left().into_iter().find(|k| texts(vec![k.clone()]) == ["new, earlier"]).unwrap().0;
        let (mut c, at) = c.take_up(&copy).unwrap();
        assert!(c.unnamed() && at != copy && !copy.exists());
        assert_eq!(std::fs::read_to_string(beside(&at)).unwrap(), "noir");
        c.saved(&dir.join("c.json"));
        assert!(!at.exists() && !beside(&at).exists());
        assert_eq!(new_ones(&dir), ["new", "new 2", "new 2, earlier"]);
        // (names that only look like it)
        for no in ["untitled-1234567.json", "untitled_x-12345678.json", "untitledx-12345678.json", "my_untitled-12345678.json", "untitled-12345678.1a-2b-0.json"] {
            assert!(!old_new(no), "{no}");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A write still under way when the scene is saved brings no copy back,
    /// and one that comes late does not go over a later one.
    #[test]
    fn a_late_write_changes_nothing() {
        let dir = temp("late");
        let mut run = Held::new(&dir);
        let slow = run.mine();
        edit(&run, 2, "later");
        slow.write(1, "earlier", None).unwrap();
        assert!(run.has(2) && texts(vec![(run.mine.at.clone(), SystemTime::now())]) == ["later"]);
        run.saved(&dir.join("a.json"));
        slow.write(3, "too late", None).unwrap();
        assert!(!dir.join("a.json").exists() && std::fs::read_dir(&dir).unwrap().count() == 0);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// What was under a look is with its copy, gone with it, and never left
    /// for a write that had no look.
    #[test]
    fn a_look_goes_with_its_copy() {
        let dir = temp("beside");
        let a = Path::new("/somewhere/a.json");
        let look = |copy: &Path| std::fs::read_to_string(beside(copy)).ok();
        let run = Held::of(&dir, a);
        run.mine().write(1, "one", Some("noir")).unwrap();
        drop(run);
        let mut run = Held::of(&dir, a);
        let left = run.left().remove(0).0;
        run.mine().write(1, "two", Some("golden")).unwrap();
        assert_eq!((look(&left).as_deref(), look(&run.mine.at).as_deref()), (Some("noir"), Some("golden")));
        // the look taken off again before the next write
        run.mine().write(2, "two", None).unwrap();
        assert_eq!(look(&run.mine.at), None);
        run.saved(a);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Old parts go when the viewer starts. No copy does, however old: a
    /// scene without a file is nowhere else.
    #[test]
    fn old_parts_are_removed_and_no_copy() {
        let dir = temp("prune");
        for held in [Held::new(&dir), Held::of(&dir, Path::new("/somewhere/old scene.json"))] {
            held.mine().write(1, "old", Some("noir")).unwrap();
        }
        for part in ["a-12345678.1.part-7-0", "b-12345678.1.look", "notes.txt"] {
            std::fs::write(dir.join(part), "").unwrap();
        }
        let long_ago = SystemTime::now() - Duration::from_secs(400 * 24 * 3600);
        for e in std::fs::read_dir(&dir).unwrap().flatten() {
            File::options().write(true).open(e.path()).unwrap().set_modified(long_ago).unwrap();
        }
        std::fs::write(dir.join("c-12345678.1.part-7-1"), "").unwrap();
        assert_eq!(prune(&dir, KEEP), 2);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 6, "two copies and their looks, a fresh part, and what is not ours");
        assert_eq!(prune(&dir.join("not there"), KEEP), 0);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn times_in_words() {
        let back = |s: u64| ago(SystemTime::now() - std::time::Duration::from_secs(s));
        assert_eq!(back(5), "a minute ago");
        assert_eq!(back(180), "3 minutes ago");
        assert_eq!(back(3600), "60 minutes ago");
        assert_eq!(back(7200), "2 hours ago");
        assert_eq!(back(86_400), "24 hours ago");
        assert_eq!(back(3 * 86_400), "3 days ago");
        assert_eq!(back(100_000), "28 hours ago");
    }
}

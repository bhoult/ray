//! Unsaved edits, kept: a scene with edits not yet saved is written once a
//! minute, and as the window closes, to a file of its own beside the
//! preferences, so that a window closed, a crash or a power cut loses a
//! minute's work at most. The scene's file is never touched. The next time
//! the scene is opened, what was kept is offered (File > Recover unsaved
//! edits); saving the scene that has those edits, or giving them up, removes
//! it. Nothing else does.
//!
//! A copy is `SCENE.RUN.json` in `dir`/scenes. SCENE is the scene's file, by
//! its name and a number for its whole path; or for a scene that has no file
//! `new.` and a number of its own, which stays with it when it is recovered
//! (the name it shows is any new scene's, and once was all that told them
//! apart: saving one removed another's copy). RUN is who wrote it: a time
//! the scene was in hand, after those that its edits are from (`1st+2nd`:
//! recovered from the copy of the first, which is this scene as it was
//! before, and goes with it when it is saved). Only that one writes it, so
//! none goes over another's; and it has the file locked for as long, which
//! ends with the program however that ends. What is not locked was left, and
//! is offered.
//!
//! Older builds write `SCENE.json` and `SCENE.kept.json` in `dir` itself, and
//! remove what is a month old there, whoever wrote it, as they start: hence
//! the folder. Theirs are offered too. They lock nothing, so one of theirs
//! may be of a ray that still runs.
//!
//! Beside a copy: a file that ends in `.of`, the scene's file (the copy's
//! name only has a number for it; if it is deleted or moved nothing else can
//! tell what the edits are of); and with a look on that the scene's file does
//! not have, one that ends in `.look` (looks.rs): what was under it, which a
//! scene's file has no field for.

use std::cell::LazyCell;
use std::fs::{File, TryLockError};
use std::io::Write;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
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

/// The folder in it that this build's copies are in.
const PLACE: &str = "scenes";

/// Whether the copy at `copy` is where older builds write theirs.
pub fn older(copy: &Path) -> bool {
    !copy.parent().is_some_and(|p| p.ends_with(PLACE))
}

fn whole(scene: &Path) -> PathBuf {
    std::fs::canonicalize(scene).or_else(|_| std::path::absolute(scene)).unwrap_or_else(|_| scene.to_path_buf())
}

/// The scene's file name without its ending, as a file name's part, and a
/// number for its whole path (two scenes of one name in different folders
/// keep their edits apart).
fn name(scene: &Path) -> String {
    let whole = whole(scene);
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

/// The file that a copy called `name` is of, as far as the name says it (its
/// folder is only in the number).
fn called(name: &str) -> Option<PathBuf> {
    let (stem, hash) = name.split('.').next()?.rsplit_once('-')?;
    (hash.len() == 8 && hash.chars().all(|c| c.is_ascii_hexdigit())).then(|| format!("{stem}.json").into())
}

fn file_name(p: &Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

/// What is kept with the copy at `copy` and has no place in it.
pub fn beside(copy: &Path) -> PathBuf {
    copy.with_extension("look")
}

/// Where it says which file the copy at `copy` is of.
fn of(copy: &Path) -> PathBuf {
    copy.with_extension("of")
}

/// That file, if it says.
fn file_of(copy: &Path) -> Option<PathBuf> {
    std::fs::read(of(copy)).ok().map(|b| std::ffi::OsString::from_vec(b).into())
}

fn remove(file: &Path) {
    let _ = std::fs::remove_file(file);
}

/// A copy goes, and what is beside it.
fn erase(copy: &Path) {
    [copy, &beside(copy), &of(copy)].into_iter().for_each(remove);
}

/// Writes `text` beside the file `to`, then renames it to that: whole or not
/// at all, and locked before it is there. The lock is the file returned.
fn put(to: &Path, text: &[u8]) -> std::io::Result<File> {
    static N: AtomicU32 = AtomicU32::new(0);
    let part = to.with_extension(format!("part-{}-{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed)));
    let write = || {
        let mut f = File::create(&part)?;
        // (a file system without locks: as it was before there were any)
        let _ = f.try_lock();
        f.write_all(text)?;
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
    let files = [dir.to_path_buf(), dir.join(PLACE)].into_iter().filter_map(|d| std::fs::read_dir(d).ok()).flatten().flatten();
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

/// The scenes left unsaved that no file can be opened for, the latest first:
/// those that never had one, and those whose file is gone, with the file it
/// was. A copy of an older build does not say, and is taken for one of these
/// unless its file is among the ones `known` (its name alone is then what is
/// known of it).
pub fn without_file(dir: &Path, known: impl FnOnce() -> Vec<PathBuf>) -> Vec<(Kept, Option<PathBuf>)> {
    let there = LazyCell::new(|| known().iter().filter(|p| p.exists()).map(|p| name(p)).collect::<Vec<_>>());
    let without = |copy: Kept| {
        let (n, had) = (file_name(&copy.0), file_of(&copy.0));
        if n.starts_with(NEW) || old_new(&n) {
            return Some((copy, had));
        }
        let had = match had {
            Some(file) => (!file.exists()).then_some(file),
            None => called(&n).filter(|_| !there.iter().any(|key| n.strip_prefix(key.as_str()).is_some_and(|n| n.starts_with('.')))),
        };
        had.map(|file| (copy, Some(file)))
    };
    copies(dir, |_| true).into_iter().filter_map(without).collect()
}

/// This run's copy of the scene in hand. (Written on a thread: the thread
/// has a clone.)
#[derive(Clone)]
pub struct Mine {
    at: PathBuf,
    /// the scene's file (or of one that has none, the one it had)
    of: Option<PathBuf>,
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

/// The runs that the copy called `name` is of, in their order, if it is of
/// the scene `key`: the last wrote it.
fn runs<'a>(name: &'a str, key: &str) -> Option<Vec<&'a str>> {
    Some(name.strip_prefix(key)?.strip_prefix('.')?.strip_suffix(".json")?.split('+').collect())
}

impl Mine {
    /// Of the scene `key`, its edits so far from the runs `before`.
    fn new(dir: &Path, key: &str, of: Option<PathBuf>, before: &[&str]) -> Mine {
        let this = number();
        // (a file's name has its limit: the first of very many are let go of)
        let room = 200usize.saturating_sub(key.len()) / (this.len() + 4);
        let runs = [&before[before.len().saturating_sub(room)..], &[this.as_str()]].concat().join("+");
        Mine { at: dir.join(PLACE).join(format!("{key}.{runs}.json")), of, written: Default::default() }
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
        // (what goes beside it first: a copy is never without)
        match look {
            Some(look) => drop(put(&beside(&self.at), look.as_bytes())?),
            None => remove(&beside(&self.at)),
        }
        if let (None, Some(file)) = (&w.lock, &self.of) {
            put(&of(&self.at), file.as_os_str().as_bytes())?;
        }
        w.lock = Some(put(&self.at, text.as_bytes())?);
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
    /// its file; of a scene that has none, the one it had, if it is gone
    of: Option<PathBuf>,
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
    fn with_key(dir: &Path, key: String, of: Option<PathBuf>) -> Held {
        Held { dir: dir.to_path_buf(), mine: Mine::new(dir, &key, of.clone(), &[]), key, of, from: None }
    }

    /// The scene of the file `scene`.
    pub fn of(dir: &Path, scene: &Path) -> Held {
        Held::with_key(dir, name(scene), Some(whole(scene)))
    }

    /// A scene that has no file, unlike any other.
    pub fn new(dir: &Path) -> Held {
        Held::with_key(dir, format!("{NEW}{}", number()), None)
    }

    /// Whether it has no file.
    pub fn unnamed(&self) -> bool {
        self.key.starts_with(NEW)
    }

    /// The file that a scene without one had, if it is known to have had any.
    pub fn had(&self) -> Option<&Path> {
        self.of.as_deref().filter(|_| self.unnamed())
    }

    /// The runs that the edits in hand are from, this one the last.
    fn runs(&self) -> Vec<String> {
        runs(&file_name(&self.mine.at), &self.key).unwrap_or_default().into_iter().map(String::from).collect()
    }

    /// Where this run writes its copy.
    pub fn mine(&self) -> Mine {
        self.mine.clone()
    }

    /// Whether the scene as it was at this run's `nth` write is kept: it is
    /// done, and there. (Before the first: as it was opened, which is what
    /// the copy it was recovered from has, if it was.)
    pub fn has(&self, nth: u64) -> bool {
        // (the very file: another may have been put in its place)
        if nth == 0 {
            return self.from.as_ref().is_none_or(|(at, lock)| is_at(lock, at));
        }
        let w = self.mine.written();
        w.nth == nth && w.lock.as_ref().is_some_and(|lock| is_at(lock, &self.mine.at))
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
    /// copy is then. (The one it was recovered from is still in this one's
    /// hands too, until this one is dropped: what comes of it may fail.)
    pub fn take_up(&self, copy: &Path) -> Result<(Held, PathBuf), String> {
        let lock = match &self.from {
            Some((at, lock)) if at == copy => lock.try_clone().map_err(|e| e.to_string())?,
            _ => claim(copy).ok_or("it is open in another ray, or gone")?,
        };
        let name = file_name(copy);
        let (mut held, its_name) = if name.strip_prefix(&self.key).is_some_and(|n| n.starts_with('.')) {
            (Held::with_key(&self.dir, self.key.clone(), self.of.clone()), true)
        } else if name.starts_with(NEW) {
            (Held::with_key(&self.dir, name.splitn(3, '.').take(2).collect::<Vec<_>>().join("."), file_of(copy)), true)
        } else {
            // (an older build's new scene, under a name that others had too;
            // or one whose file is gone: from now on it is known as itself)
            let had = file_of(copy).or_else(|| called(&name).filter(|_| !old_new(&name)));
            (Held::with_key(&self.dir, format!("{NEW}{}", number()), had), false)
        };
        // (where older builds are at home it is not safe: they would remove
        // it one day, or put another in its place)
        let mut at = copy.to_path_buf();
        if older(copy) || !its_name {
            let to = held.mine.at.clone();
            let moved = std::fs::create_dir_all(self.dir.join(PLACE)).and_then(|_| std::fs::rename(copy, &to));
            if moved.is_ok() {
                let _ = std::fs::rename(beside(copy), beside(&to));
                remove(&of(copy));
                if let Some(file) = &held.of {
                    let _ = put(&of(&to), file.as_os_str().as_bytes());
                }
                at = to;
            }
        }
        held.from = Some((at.clone(), lock));
        held.begin();
        Ok((held, at))
    }

    /// A copy is begun for this run's edits: after what they are from.
    fn begin(&mut self) {
        let from = self.from.as_ref().filter(|f| !older(&f.0)).map(|f| file_name(&f.0));
        let before = from.as_deref().and_then(|n| runs(n, &self.key)).unwrap_or_default();
        self.mine = Mine::new(&self.dir, &self.key, self.of.clone(), &before);
    }

    /// The scene is saved, as the file `to`: that is the scene in hand now,
    /// and nothing is kept of the edits saved: this run's, and those they are
    /// from. Any other copy has edits that are not in it, though it be of
    /// the same file: another window's, those of one that was offered and
    /// not taken, or of the scene whose file this one went over.
    pub fn saved(&mut self, to: &Path) {
        let ours = self.runs();
        self.mine.forget();
        let from = self.from.take();
        let earlier = |n: &str| runs(n, &self.key).is_some_and(|r| r.last().is_some_and(|last| ours.iter().any(|o| o == last)));
        for (copy, _) in copies(&self.dir, earlier) {
            // (what is where the one recovered was, and is not it, is another's)
            if from.as_ref().is_none_or(|f| f.0 != copy) {
                self.discard(&copy);
            }
        }
        if let Some((copy, lock)) = from
            && is_at(&lock, &copy)
        {
            erase(&copy);
        }
        *self = Held::of(&self.dir, to);
    }

    /// This run's edits are gone (undone, or given up for the file's scene):
    /// its copy goes. What was left before stays until it is discarded or
    /// the scene is saved.
    pub fn forget(&mut self) {
        self.mine.forget();
        self.begin();
    }

    /// The scene in hand is the file's again, not the one recovered.
    pub fn given_up(&mut self) {
        self.from = None;
        self.forget();
    }

    /// A copy that was left is not wanted. Whether it is gone (not while
    /// another run has it in hand).
    pub fn discard(&mut self, copy: &Path) -> bool {
        let lock = match self.from.take_if(|f| f.0 == copy) {
            Some((_, lock)) => is_at(&lock, copy).then_some(lock),
            None => claim(copy),
        };
        if lock.is_some() {
            erase(copy);
        }
        lock.is_some()
    }
}

/// Removes the parts that writes cut short have left in `dir`, longer ago
/// than `age`. How many went.
pub fn prune(dir: &Path, age: Duration) -> usize {
    let now = SystemTime::now();
    [dir.to_path_buf(), dir.join(PLACE)]
        .into_iter()
        .filter_map(|d| std::fs::read_dir(d).ok())
        .flatten()
        .flatten()
        .filter(|e| {
            let at = e.path();
            // (what was beside a copy, without it, is such a part too)
            let part = file_name(&at).contains(".part-") || (at.extension().is_some_and(|x| x == "look" || x == "of") && !at.with_extension("json").exists());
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

    /// (in no order: copies written within one tick of the clock have none)
    fn texts(left: Vec<Kept>) -> Vec<String> {
        let mut t: Vec<String> = left.iter().map(|k| std::fs::read_to_string(&k.0).unwrap()).collect();
        t.sort();
        t
    }

    fn the_one(left: Vec<Kept>, text: &str) -> PathBuf {
        left.into_iter().find(|k| std::fs::read_to_string(&k.0).unwrap() == text).unwrap().0
    }

    /// The files in `dir` and in the folder in it.
    fn files(dir: &Path) -> Vec<PathBuf> {
        let list = |d: PathBuf| std::fs::read_dir(d).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.is_file());
        list(dir.to_path_buf()).chain(list(dir.join("scenes"))).collect()
    }

    fn new_ones(dir: &Path) -> Vec<String> {
        texts(new_scenes(dir))
    }

    /// A scene with a file: its unsaved edits are offered when it is opened
    /// again, and until they are saved; another run's never go over them; two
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
        assert_eq!(texts(run.left()), ["three", "two"]);
        // the edits of this run given up: what was left stays
        edit(&run, 1, "four");
        run.forget();
        assert_eq!(run.left().len(), 2);
        // recovered, and given up for the file's scene: still there
        let copy = the_one(run.left(), "three");
        let (mut run, at) = run.take_up(&copy).unwrap();
        assert!(at == copy && run.has(0) && texts(run.left()) == ["two"]);
        run.given_up();
        assert_eq!(run.left().len(), 2);
        // not wanted: that one goes
        assert!(run.discard(&copy) && !run.discard(&copy));
        assert_eq!(texts(run.left()), ["two"]);
        // saved: this run's go. What was offered and not taken is not in the
        // file, and stays; taken and saved, it goes too
        edit(&run, 1, "five");
        run.saved(a);
        assert_eq!(texts(run.left()), ["two"]);
        let copy = the_one(run.left(), "two");
        let (mut run, _) = run.take_up(&copy).unwrap();
        edit(&run, 1, "six");
        run.saved(a);
        assert!(files(&dir).is_empty(), "left behind: {:?}", files(&dir));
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
            let copy = the_one(e.left(), &text[..text.len() - 1]);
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
        // and saved again: the file is this one's now, those edits are not
        edit(&run, 1, "a, later");
        run.saved(&b);
        assert_eq!(texts(run.left()), ["b"]);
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
        let two = Held::new(&dir);
        let copy = two.left()[0].0.clone();
        // recovered by one of them, it is not there for the other
        let three = Held::new(&dir);
        let (two, _) = two.take_up(&copy).unwrap();
        assert!(three.left().is_empty());
        drop(two);
        assert_eq!(texts(three.left()), ["one"]);
        drop(three);
        // the same file open in both: a save by one leaves the other's edits
        let scene = dir.join("scene.json");
        let (mut p, q) = (Held::of(&dir, &scene), Held::of(&dir, &scene));
        edit(&p, 1, "p");
        edit(&q, 1, "q");
        p.saved(&scene);
        assert!(q.has(1));
        // the other is closed, or crashes, before the save: nobody was told
        // of its edits
        edit(&p, 1, "p, later");
        drop(q);
        p.saved(&scene);
        assert_eq!(texts(p.left()), ["q"]);
        // one scene gone on with twice from one copy: each keeps its own
        let r = the_one(p.left(), "q");
        let (one, _) = p.take_up(&r).unwrap();
        edit(&one, 1, "q one");
        drop(one);
        let (mut two, _) = Held::of(&dir, &scene).take_up(&r).unwrap();
        edit(&two, 1, "q two");
        two.saved(&scene);
        assert_eq!(texts(two.left()), ["q one"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// An older build tidies `dir` as it starts: whatever is there a month
    /// old goes, in hand or not.
    #[test]
    fn an_older_ray_tidies_none_of_these_away() {
        let dir = temp("tidied");
        let scene = dir.join("scene.json");
        let (mine, new) = (Held::of(&dir, &scene), Held::new(&dir));
        edit(&mine, 1, "mine");
        edit(&new, 1, "new");
        drop(new);
        let long_ago = SystemTime::now() - Duration::from_secs(31 * 24 * 3600);
        for f in files(&dir) {
            File::options().write(true).open(f).unwrap().set_modified(long_ago).unwrap();
        }
        for f in std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.path()).filter(|p| p.is_file()) {
            if file_name(&f).ends_with(".json") || file_name(&f).contains(".part-") {
                remove(&f);
            }
        }
        assert!(mine.has(1) && new_ones(&dir) == ["new"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// An older build that has the same scene open, and locks nothing: its
    /// edits stay when the scene is saved here (it takes them for kept, and
    /// writes nothing as it closes).
    #[test]
    fn an_older_ray_beside_this_one_keeps_its_edits() {
        let dir = temp("beside-older");
        let scene = dir.join("scene.json");
        let (its, aside) = (dir.join(format!("{}.json", name(&scene))), dir.join(format!("{}.kept.json", name(&scene))));
        let mut mine = Held::of(&dir, &scene);
        edit(&mine, 1, "mine");
        std::fs::write(&its, "its").unwrap();
        assert_eq!(texts(mine.left()), ["its"]);
        mine.saved(&scene);
        assert_eq!(texts(mine.left()), ["its"]);
        // what was set aside is recovered here; then it opens the scene, and
        // sets another aside in that one's place. That is not the one here
        std::fs::rename(&its, &aside).unwrap();
        let (mut mine, _) = mine.take_up(&aside).unwrap();
        std::fs::write(&its, "its next").unwrap();
        std::fs::rename(&its, &aside).unwrap();
        assert!(mine.has(0), "what was recovered is still kept");
        mine.saved(&scene);
        assert_eq!(texts(mine.left()), ["its next"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Another file in the place of the copy that was recovered: that is not
    /// it. (On the window's closing nothing was written, as it was there.)
    #[test]
    fn a_copy_replaced_is_not_the_one_in_hand() {
        let dir = temp("replaced");
        let scene = dir.join("scene.json");
        edit(&Held::of(&dir, &scene), 1, "mine");
        let run = Held::of(&dir, &scene);
        let copy = the_one(run.left(), "mine");
        let (mut run, at) = run.take_up(&copy).unwrap();
        assert!(run.has(0));
        std::fs::write(dir.join("other"), "another's").unwrap();
        std::fs::rename(dir.join("other"), &at).unwrap();
        assert!(!run.has(0));
        run.saved(&scene);
        assert_eq!(texts(run.left()), ["another's"], "nor is it saved with it");
        edit(&run, 1, "more");
        std::fs::write(dir.join("other"), "another's").unwrap();
        std::fs::rename(dir.join("other"), &run.mine.at).unwrap();
        assert!(!run.has(1));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Edits that cannot be written are not taken for kept, and what was
    /// kept before is as it was.
    #[test]
    fn a_write_that_fails_keeps_nothing() {
        let dir = temp("fails");
        std::fs::write(dir.join("a file"), "").unwrap();
        let run = Held::new(&dir.join("a file"));
        assert!(run.mine().write(1, "one", None).is_err() && !run.has(1));
        let run = Held::new(&dir);
        edit(&run, 1, "one");
        let folder = run.mine.at.parent().unwrap().to_path_buf();
        let may = |mode: u32| std::fs::set_permissions(&folder, std::os::unix::fs::PermissionsExt::from_mode(mode)).unwrap();
        may(0o555);
        let r = run.mine().write(2, "two", None);
        may(0o755);
        // (root may write anywhere)
        if r.is_err() {
            assert!(run.has(1) && !run.has(2));
            drop(run);
            assert_eq!(new_ones(&dir), ["one"]);
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Edits of a scene whose file is gone are found without it, with the
    /// name it had, and go on as a scene without a file.
    #[test]
    fn a_scene_whose_file_is_gone_is_found() {
        let dir = temp("gone");
        let at = |n: &str| dir.canonicalize().unwrap().join("in").join(n);
        std::fs::create_dir_all(dir.join("in")).unwrap();
        for n in ["house.json", "tree.json", "old house.json", "old tree.json"] {
            std::fs::write(at(n), "{}").unwrap();
        }
        let found = || {
            let known = || ["house.json", "tree.json", "old house.json", "old tree.json"].map(&at).to_vec();
            let mut all: Vec<_> = without_file(&dir, known).into_iter().map(|(k, had)| (texts(vec![k]).remove(0), had)).collect();
            all.sort();
            all
        };
        edit(&Held::new(&dir), 1, "new");
        for n in ["house", "tree"] {
            edit(&Held::of(&dir, &at(&format!("{n}.json"))), 1, n);
            // (and an older build's, which does not say of which file)
            std::fs::write(dir.join(format!("{}.json", name(&at(&format!("old {n}.json"))))), format!("old {n}")).unwrap();
        }
        assert_eq!(found(), [("new".to_string(), None)]);
        for n in ["house.json", "old house.json"] {
            std::fs::remove_file(at(n)).unwrap();
        }
        let (house, old) = (("house".to_string(), Some(at("house.json"))), ("old house".to_string(), Some(PathBuf::from("old_house.json"))));
        assert_eq!(found(), [house, ("new".to_string(), None), old]);
        // gone on with, left, and found again: by the same name
        for (text, had) in [("house", at("house.json")), ("old house", "old_house.json".into())] {
            let copy = the_one(without_file(&dir, Vec::new).into_iter().map(|f| f.0).collect(), text);
            let (run, _) = Held::new(&dir).take_up(&copy).unwrap();
            assert!(run.unnamed() && run.had() == Some(&*had) && !copy.exists());
            edit(&run, 1, &format!("{text}, more"));
            drop(run);
            assert!(found().contains(&(text.to_string(), Some(had.clone()))));
            let (mut run, _) = Held::new(&dir).take_up(&the_one(new_scenes(&dir), &format!("{text}, more"))).unwrap();
            // (a save takes the name again, if that is what is agreed to)
            run.saved(&at("house.json"));
            assert!(!run.unnamed() && run.had().is_none());
        }
        assert_eq!(found(), [("new".to_string(), None)]);
        assert_eq!(files(&dir).iter().filter(|f| f.extension().is_some_and(|x| x == "of")).count(), 1, "the tree's");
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
        assert_eq!(texts(a.left()), ["a", "a, earlier"]);
        for text in ["a", "a, earlier"] {
            let copy = the_one(a.left(), text);
            assert!(older(&copy));
            a = a.take_up(&copy).unwrap().0;
            a.saved(scene);
        }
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
        let c = Held::new(&dir);
        let copy = the_one(c.left(), "new, earlier");
        let (mut c, at) = c.take_up(&copy).unwrap();
        assert!(c.unnamed() && c.had().is_none() && at != copy && !copy.exists());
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
        assert!(files(&dir).is_empty(), "{:?}", files(&dir));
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
        let (mut run, _) = run.take_up(&left).unwrap();
        run.saved(a);
        assert!(files(&dir).is_empty(), "{:?}", files(&dir));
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
        for part in ["a-12345678.1.part-7-0", "scenes/a-12345678.1.part-7-0", "b-12345678.1.look", "scenes/b-12345678.1.look", "notes.txt"] {
            std::fs::write(dir.join(part), "").unwrap();
        }
        let long_ago = SystemTime::now() - Duration::from_secs(400 * 24 * 3600);
        for f in files(&dir) {
            File::options().write(true).open(f).unwrap().set_modified(long_ago).unwrap();
        }
        std::fs::write(dir.join("c-12345678.1.part-7-1"), "").unwrap();
        assert_eq!(prune(&dir, KEEP), 4);
        assert_eq!(files(&dir).len(), 7, "two copies and their looks, the file one is of, a fresh part, and what is not ours");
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

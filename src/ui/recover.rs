//! Unsaved edits, kept: a scene with edits not yet saved is written once a
//! minute, and as the window closes, to a file of its own beside the
//! preferences, so that a window closed, a crash or a power cut loses a
//! minute's work at most. The scene's file is never touched. The next time
//! the scene is opened, what was kept is offered (File > Recover unsaved
//! edits); saving the scene, or giving its edits up, removes it.
//!
//! Two copies a scene at most, in `dir`: `NAME-HASH.json`, this run's, and
//! `NAME-HASH.kept.json`, what an earlier run left, set aside when the scene
//! is opened so that this run's own writes do not go over it before it has
//! been looked at. With a look on that the scene's file does not have, each
//! has a file beside it that ends in `.look` (looks.rs): what was under it,
//! which a scene's file has no field for.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// How long edits may go without being kept, seconds.
pub const EVERY: f32 = 60.0;

/// Copies not written for this long are removed when the viewer starts:
/// they are for the edits of a window closed or a program stopped, not a
/// store, and every scene ever left with unsaved edits would have one
/// (a scratch scene made over the MCP and never opened again, for one).
pub const KEEP: std::time::Duration = std::time::Duration::from_secs(30 * 24 * 3600);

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

/// This run's file for the scene at `scene`.
pub fn file(dir: &Path, scene: &Path) -> PathBuf {
    dir.join(format!("{}.json", name(scene)))
}

/// What an earlier run left of it, set aside.
pub fn kept(dir: &Path, scene: &Path) -> PathBuf {
    dir.join(format!("{}.kept.json", name(scene)))
}

/// What is kept with the copy at `copy` and has no place in it.
pub fn beside(copy: &Path) -> PathBuf {
    copy.with_extension("look")
}

/// Keeps `text` (the scene as it is, with its unsaved edits) for the scene
/// at `scene`, and `look` beside it: each whole or not at all.
pub fn write(dir: &Path, scene: &Path, text: &str, look: Option<&str>) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let to = file(dir, scene);
    // (the look first: a copy is never without the one it had)
    match look {
        Some(look) => put(&beside(&to), look)?,
        None => remove(&beside(&to)),
    }
    put(&to, text)
}

fn remove(file: &Path) {
    let _ = std::fs::remove_file(file);
}

/// Writes `text` beside the file `to`, then renames it to that.
fn put(to: &Path, text: &str) -> std::io::Result<()> {
    static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let part = to.with_extension(format!("part-{}-{}", std::process::id(), N.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
    std::fs::write(&part, text).and_then(|_| std::fs::rename(&part, to)).inspect_err(|_| remove(&part))
}

/// The scene at `scene` is opened: what an earlier run kept of its unsaved
/// edits is set aside (over anything set aside before: it is the newer),
/// and what is set aside is returned with when it was written.
pub fn take(dir: &Path, scene: &Path) -> Option<(PathBuf, SystemTime)> {
    let (from, to) = (file(dir, scene), kept(dir, scene));
    if from.exists() && std::fs::rename(&from, &to).is_ok() && std::fs::rename(beside(&from), beside(&to)).is_err() {
        // (it had none: what is there was the last one's)
        remove(&beside(&to));
    }
    let when = std::fs::metadata(&to).and_then(|m| m.modified()).ok()?;
    Some((to, when))
}

/// This run's edits to the scene are saved or given up: its file goes
/// (what an earlier run left stays until `clear`).
pub fn forget(dir: &Path, scene: &Path) {
    let copy = file(dir, scene);
    remove(&copy);
    remove(&beside(&copy));
}

/// What an earlier run left is not wanted: it goes (this run's stays).
pub fn discard(dir: &Path, scene: &Path) {
    let copy = kept(dir, scene);
    remove(&copy);
    remove(&beside(&copy));
}

/// The scene is saved as it is now: nothing is kept of its edits, this
/// run's or an earlier one's.
pub fn clear(dir: &Path, scene: &Path) {
    forget(dir, scene);
    discard(dir, scene);
}

/// Removes what is in `dir` and was last written longer ago than `age`
/// (the copies, and any part of one left by a write that was cut short).
/// How many files went.
pub fn prune(dir: &Path, age: std::time::Duration) -> usize {
    let Ok(entries) = std::fs::read_dir(dir) else { return 0 };
    let now = SystemTime::now();
    entries
        .flatten()
        .filter(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let ours = name.ends_with(".json") || name.ends_with(".look") || name.contains(".part-");
            let old = e.metadata().and_then(|m| m.modified()).is_ok_and(|t| now.duration_since(t).is_ok_and(|d| d > age));
            ours && old && e.file_type().is_ok_and(|t| t.is_file()) && std::fs::remove_file(e.path()).is_ok()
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

    /// Unsaved edits kept, set aside when the scene is opened again, and
    /// gone when it is saved; two scenes of one name do not share a file.
    #[test]
    fn edits_are_kept_and_offered_once() {
        let dir = std::env::temp_dir().join(format!("ray-test-{}-recover", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (a, b) = (Path::new("/somewhere/scenes/my scene.json"), Path::new("/elsewhere/my scene.json"));
        assert_ne!(file(&dir, a), file(&dir, b), "the same name in two folders");
        assert!(file(&dir, a).file_name().unwrap().to_string_lossy().starts_with("my_scene-"));
        assert_eq!(file(&dir, a), file(&dir, a));
        // nothing kept: nothing offered
        assert!(take(&dir, a).is_none());
        // kept twice: the later
        write(&dir, a, "one", None).unwrap();
        write(&dir, a, "two", None).unwrap();
        assert_eq!(std::fs::read_to_string(file(&dir, a)).unwrap(), "two");
        assert!(take(&dir, b).is_none(), "the other scene has none");
        // opened again: set aside and offered; this run's own go beside it
        let (offered, when) = take(&dir, a).unwrap();
        assert_eq!((offered.clone(), std::fs::read_to_string(&offered).unwrap().as_str()), (kept(&dir, a), "two"));
        assert!(when <= SystemTime::now() && !file(&dir, a).exists());
        write(&dir, a, "three", None).unwrap();
        assert_eq!(std::fs::read_to_string(&offered).unwrap(), "two", "what was offered is not written over");
        // given up: this run's goes, the offer stays; and still offered next time
        forget(&dir, a);
        assert!(!file(&dir, a).exists() && offered.exists());
        assert_eq!(take(&dir, a).map(|t| t.0), Some(offered.clone()));
        // a later run's replaces the offer
        write(&dir, a, "four", None).unwrap();
        assert_eq!(std::fs::read_to_string(take(&dir, a).unwrap().0).unwrap(), "four");
        // not wanted: the offer goes, this run's own stay
        write(&dir, a, "mine", None).unwrap();
        discard(&dir, a);
        assert!(!kept(&dir, a).exists() && file(&dir, a).exists());
        // saved: nothing left
        write(&dir, a, "five", None).unwrap();
        clear(&dir, a);
        assert!(take(&dir, a).is_none());
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0, "no parts left behind");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// What was under a look goes wherever its copy goes: set aside with it,
    /// gone with it, and never left for a copy that had no look.
    #[test]
    fn a_look_goes_with_its_copy() {
        let dir = std::env::temp_dir().join(format!("ray-test-{}-beside", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let a = Path::new("/somewhere/a.json");
        let look = |copy: &Path| std::fs::read_to_string(beside(copy)).ok();
        write(&dir, a, "one", Some("noir")).unwrap();
        let (offered, _) = take(&dir, a).unwrap();
        assert_eq!((look(&offered).as_deref(), look(&file(&dir, a))), (Some("noir"), None));
        // this run's own, beside what is offered
        write(&dir, a, "two", Some("golden")).unwrap();
        assert_eq!(look(&offered).as_deref(), Some("noir"));
        // the look taken off again before the next write
        write(&dir, a, "two", None).unwrap();
        assert_eq!(look(&file(&dir, a)), None);
        assert_eq!(take(&dir, a).map(|t| look(&t.0)), Some(None), "the last copy's look is not this one's");
        write(&dir, a, "three", Some("cold")).unwrap();
        forget(&dir, a);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "the copy offered");
        write(&dir, a, "four", Some("cold")).unwrap();
        clear(&dir, a);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Old copies go when the viewer starts; fresh ones, and what is not a
    /// copy, stay.
    #[test]
    fn old_copies_are_removed() {
        let dir = std::env::temp_dir().join(format!("ray-test-{}-prune", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let scene = Path::new("/somewhere/old scene.json");
        write(&dir, scene, "old", None).unwrap();
        let _ = take(&dir, scene);
        write(&dir, scene, "old too", None).unwrap();
        write(&dir, Path::new("/somewhere/new scene.json"), "new", None).unwrap();
        std::fs::write(dir.join("notes.txt"), "not a copy").unwrap();
        let long_ago = SystemTime::now() - std::time::Duration::from_secs(40 * 24 * 3600);
        for f in [file(&dir, scene), kept(&dir, scene), dir.join("notes.txt")] {
            std::fs::File::options().write(true).open(&f).unwrap().set_modified(long_ago).unwrap();
        }
        assert_eq!(prune(&dir, KEEP), 2, "the old scene's two copies");
        assert!(!file(&dir, scene).exists() && !kept(&dir, scene).exists());
        assert!(file(&dir, Path::new("/somewhere/new scene.json")).exists() && dir.join("notes.txt").exists());
        assert_eq!(prune(&dir, KEEP), 0);
        assert_eq!(prune(&dir.join("not there"), KEEP), 0);
        let _ = std::fs::remove_dir_all(&dir);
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

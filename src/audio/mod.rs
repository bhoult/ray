//! ray's sound, all of it worked out from formulas as it plays (no sample
//! files): what things are made of and how that rings (`family.rs`), the
//! synthesizer and mixer (`synth.rs`: blocks of stereo samples from events
//! and a state, the same every time, so tests and videos render it without
//! a sound card), its sound written to a file (`wav.rs`), and the
//! thread that plays it on the default device (`out.rs`). What the scene
//! does is turned into those events by `ui/sound.rs`.

pub mod family;
pub mod out;
pub mod synth;
pub mod wav;

use std::sync::atomic::{AtomicBool, Ordering};

static SILENT: AtomicBool = AtomicBool::new(false);

/// No sound for as long as this program runs (--no-sound).
pub fn forbid() {
    SILENT.store(true, Ordering::Relaxed);
}

/// Whether sound may be played aloud at all: not with --no-sound or
/// RAY_NO_SOUND, nor in a test of the viewer (any RAY_TEST_ variable).
pub fn allowed() -> bool {
    !SILENT.load(Ordering::Relaxed) && std::env::var_os("RAY_NO_SOUND").is_none() && !std::env::vars_os().any(|(k, _)| k.to_string_lossy().starts_with("RAY_TEST_"))
}

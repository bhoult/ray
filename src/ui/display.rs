//! The displays' refresh rates: what a moving view's frame rate follows when
//! the render settings leave it to the display (`MotionRate::Display`).
//!
//! The window is not told its display's rate (egui passes on the display's
//! size, not its refresh), so the desktop is asked: GNOME's compositor lists
//! every display's current mode over D-Bus, read here with `gdbus`, on a
//! thread, at start and again when the window is on a display of a size not
//! asked about before (a desktop that does not answer is not asked over and
//! over). On another desktop, or without `gdbus`, there is no answer and
//! the frame rate is 60. `cargo test this_desktop -- --ignored --nocapture`
//! prints what this desktop says.

use std::sync::Mutex;
use std::time::{Duration, Instant};

/// A display's current mode: pixels, and frames a second.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Display {
    pub size: [u32; 2],
    pub hz: f32,
}

/// The frame rate when the display's is not known.
pub const FALLBACK: f32 = 60.0;

struct State {
    displays: Vec<Display>,
    /// when the desktop was last asked, and for a window on a display of
    /// what size (None: at start, before the window knew)
    asked: Option<(Instant, Option<[u32; 2]>)>,
}

static STATE: Mutex<State> = Mutex::new(State { displays: Vec::new(), asked: None });

/// Asks the desktop for its displays, on a thread (the answer is there for
/// `rate_for` a few milliseconds later; none comes on a desktop that does
/// not answer), for a window on a display of `size` pixels (None: not known
/// yet). Once at start, then only when the window is on a display of a size
/// not asked about before, and not more than once every few seconds: a
/// desktop that does not answer is asked once.
pub fn ask(size: Option<[u32; 2]>) {
    {
        let mut s = STATE.lock().unwrap();
        if s.asked.is_some_and(|(t, for_size)| for_size == size || size.is_none() || t.elapsed() < Duration::from_secs(5)) {
            return;
        }
        s.asked = Some((Instant::now(), size));
    }
    let _ = std::thread::Builder::new().name("displays".into()).spawn(|| {
        let found = desktop_answer().map(|text| current_modes(&text)).unwrap_or_default();
        if !found.is_empty() {
            let mut s = STATE.lock().unwrap();
            if s.displays != found {
                let list: Vec<String> = found.iter().map(|d| format!("{} x {} at {:.2} Hz", d.size[0], d.size[1], d.hz)).collect();
                eprintln!("ray: displays: {}", list.join(", "));
            }
            s.displays = found;
        }
    });
}

/// GNOME's compositor's list of displays and their modes, as `gdbus` prints
/// it (None: no such desktop, or no `gdbus`).
fn desktop_answer() -> Option<String> {
    let out = std::process::Command::new("gdbus")
        .args(["call", "--session", "--timeout", "2", "--dest", "org.gnome.Mutter.DisplayConfig"])
        .args(["--object-path", "/org/gnome/Mutter/DisplayConfig", "--method", "org.gnome.Mutter.DisplayConfig.GetCurrentState"])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

/// The displays' current modes in the compositor's answer (a GVariant as
/// text): every mode is `('3840x2160@60.000', 3840, 2160, 60.0, ...,
/// {'is-current': <true>, ...})`, the current ones marked so.
fn current_modes(text: &str) -> Vec<Display> {
    let mut found = Vec::new();
    // (each mode begins "('WxH@": split there, and read the three numbers
    // after the name; the mark is within the mode's own text)
    for part in text.split("('").skip(1) {
        let Some((name, rest)) = part.split_once("',") else { continue };
        if !name.contains('@') || !name.split('@').next().is_some_and(|wh| wh.split('x').count() == 2 && wh.chars().all(|c| c.is_ascii_digit() || c == 'x')) {
            continue;
        }
        let mut nums = rest.split(',').map(str::trim);
        let (Some(w), Some(h), Some(hz)) = (nums.next().and_then(|v| v.parse().ok()), nums.next().and_then(|v| v.parse().ok()), nums.next().and_then(|v| v.parse::<f32>().ok())) else { continue };
        if rest.contains("'is-current': <true>") && hz > 1.0 {
            found.push(Display { size: [w, h], hz });
        }
    }
    found
}

/// The rate of the display the window is on, `size` pixels (None: the window
/// does not know its display's size): the one of that size, or the only one
/// there is. None when the desktop has not said (yet).
pub fn rate_for(size: Option<[u32; 2]>) -> Option<f32> {
    let s = STATE.lock().unwrap();
    pick(&s.displays, size)
}

fn pick(displays: &[Display], size: Option<[u32; 2]>) -> Option<f32> {
    let near = |a: u32, b: u32| a.abs_diff(b) <= 2;
    let same: Vec<f32> = displays.iter().filter(|d| size.is_some_and(|s| near(d.size[0], s[0]) && near(d.size[1], s[1]))).map(|d| d.hz).collect();
    match (&same[..], displays) {
        // (two displays of one size: the faster, so that neither stutters)
        ([_, ..], _) => same.iter().copied().reduce(f32::max),
        ([], [only]) => Some(only.hz),
        _ => None,
    }
}

/// The frame rate to hold on a display of `hz`: its own up to 90, above
/// that the nearest whole fraction of it at or under 80 (a 144 Hz display:
/// 72), so that frames stay even without the picture going coarse for a
/// rate few renders reach.
pub fn frame_rate(hz: f32) -> f32 {
    if hz <= 90.0 {
        return hz.max(10.0);
    }
    let n = (hz / 80.0).ceil();
    hz / n
}

#[cfg(test)]
mod tests {
    use super::*;

    /// (cut from a real answer: two displays, one at 29.97 Hz)
    const ANSWER: &str = "(uint32 3, [(('DP-1', 'SAM', 'SAMSUNG', '0x01000e00'), [('4096x2160@29.970', 4096, 2160, 29.969696044921875, 1.0, [1.0, 1.3333333730697632, 2.0], {'is-current': <true>, 'is-preferred': <true>}), ('4096x2160@25.000', 4096, 2160, 25.0, 1.0, [1.0, 2.0], @a{sv} {}), ('1920x1080@60.000', 1920, 1080, 60.0, 1.0, [1.0], @a{sv} {})], {'is-builtin': <false>, 'display-name': <'Samsung 75\"'>}), (('HDMI-1', 'GSM', 'LG TV SSCR2', '0x01010101'), [('3840x2160@60.000', 3840, 2160, 60.0, 1.0, [1.0, 1.25], {'is-current': <true>, 'is-preferred': <true>}), ('3840x2160@29.970', 3840, 2160, 29.970029830932617, 1.0, [1.0], @a{sv} {})], {'display-name': <'LG 55\"'>})], [(4096, 0, 1.0, uint32 0, false, [('HDMI-1', 'GSM', 'LG TV SSCR2', '0x01010101')], @a{sv} {}), (0, 0, 1.0, 0, true, [('DP-1', 'SAM', 'SAMSUNG', '0x01000e00')], {})], {'layout-mode': <uint32 1>})";

    #[test]
    fn reads_the_current_modes() {
        let d = current_modes(ANSWER);
        assert_eq!(d.len(), 2, "{d:?}");
        assert_eq!(d[0].size, [4096, 2160]);
        assert!((d[0].hz - 29.97).abs() < 0.01);
        assert_eq!(d[1], Display { size: [3840, 2160], hz: 60.0 });
        assert!(current_modes("").is_empty());
        assert!(current_modes("Error: GDBus.Error:org.freedesktop.DBus.Error.ServiceUnknown: The name is not activatable").is_empty());
    }

    #[test]
    fn picks_the_windows_display() {
        let d = current_modes(ANSWER);
        assert!((pick(&d, Some([4096, 2160])).unwrap() - 29.97).abs() < 0.01);
        assert_eq!(pick(&d, Some([3840, 2160])), Some(60.0));
        // not known which of several: no answer; the only one there is: its rate
        assert_eq!(pick(&d, None), None);
        assert_eq!(pick(&d, Some([1920, 1080])), None);
        assert_eq!(pick(&d[1..], None), Some(60.0));
        assert_eq!(pick(&[], Some([3840, 2160])), None);
        // two of one size: the faster
        let twins = [Display { size: [3840, 2160], hz: 30.0 }, Display { size: [3840, 2160], hz: 60.0 }];
        assert_eq!(pick(&twins, Some([3840, 2160])), Some(60.0));
    }

    /// What this desktop says (a helper, not a check: it asks the session's
    /// compositor): `cargo test this_desktop -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn this_desktop() {
        match desktop_answer() {
            None => println!("the desktop did not answer (not GNOME, or no gdbus): the frame rate is {FALLBACK}"),
            Some(text) => {
                let d = current_modes(&text);
                println!("{} bytes of answer; displays: {d:?}", text.len());
                for x in &d {
                    println!("a window on the {} x {} display holds {:.2} frames a second", x.size[0], x.size[1], frame_rate(pick(&d, Some(x.size)).unwrap()));
                }
            }
        }
    }

    #[test]
    fn frame_rates() {
        assert_eq!(frame_rate(60.0), 60.0);
        assert!((frame_rate(29.97) - 29.97).abs() < 1e-3);
        assert_eq!(frame_rate(144.0), 72.0);
        assert_eq!(frame_rate(120.0), 60.0);
        assert_eq!(frame_rate(240.0), 80.0);
        assert_eq!(frame_rate(75.0), 75.0);
    }
}

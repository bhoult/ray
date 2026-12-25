//! The editor's commands: name, keys and description in one table, which the
//! menus, the keyboard and the help screen all read, so a command is called
//! and bound the same everywhere.

use eframe::egui::{self, Key, KeyboardShortcut as Ks, Modifiers};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Act {
    New,
    Open,
    Save,
    SaveAs,
    QuickSave,
    QuickLoad,
    Revert,
    Recover,
    Screenshot,
    Undo,
    Redo,
    Duplicate,
    Delete,
    Copy,
    Cut,
    Paste,
    Deselect,
    SelectAll,
    Up,
    Next,
    Previous,
    Group,
    TakeApart,
    Hide,
    Lock,
    Repeat,
    SetDown,
    Drop,
    DropAll,
    Reset,
    Pause,
    Frame,
    StartView,
    GoAround,
    GetOut,
    Panels,
    Heat,
    Outline,
    Isolate,
    Device,
    Tool,
    Help,
    Library,
    Modifiers,
    Headlight,
    Sound,
    Game,
    Record,
    RecordAround,
    Preferences,
    Palette,
}

impl Act {
    /// Whether it changes the scene (or puts another in its place), or takes
    /// something from it. Such a key does nothing while the help, the file
    /// window or the preferences are open: End is meant for the text there,
    /// and Delete for a letter of it.
    pub fn edits(self) -> bool {
        use Act::*;
        match self {
            New | QuickLoad | Revert | Recover | Undo | Redo | Duplicate | Delete | Copy | Cut | Paste | Group | TakeApart | Hide | Lock | Repeat | SetDown | Drop | DropAll | Reset => true,
            Open | Save | SaveAs | QuickSave | Screenshot | Deselect | SelectAll | Up | Next | Previous | Pause | Frame | StartView | GoAround | GetOut | Panels | Heat | Outline | Isolate | Device | Tool | Help | Library
            | Modifiers | Headlight | Sound | Game | Record | RecordAround | Preferences | Palette => false,
        }
    }
}

pub struct Action {
    pub act: Act,
    pub name: &'static str,
    /// the first is the one menus show
    pub keys: &'static [Ks],
    pub tip: &'static str,
}

const fn key(k: Key) -> Ks {
    Ks::new(Modifiers::NONE, k)
}
const fn cmd(k: Key) -> Ks {
    Ks::new(Modifiers::COMMAND, k)
}
const fn shift(k: Key) -> Ks {
    Ks::new(Modifiers::SHIFT, k)
}
const fn cmd_shift(k: Key) -> Ks {
    Ks::new(Modifiers::COMMAND.plus(Modifiers::SHIFT), k)
}

pub const ACTIONS: &[Action] = &[
    Action { act: Act::Open, name: "Open…", keys: &[cmd(Key::O)], tip: "Open another scene file (the folder of the scene open now is listed: saves/ holds every scene and the quick save)." },
    // (after Open: the first of these is what Ctrl+K and Enter do with nothing
    // typed)
    Action { act: Act::New, name: "New scene", keys: &[cmd(Key::N)], tip: "An empty floor under a clear sky, to build on. It is named when it is first saved. With unsaved edits it asks a second time (they are kept: File > Recover unsaved edits, when that scene is opened again)." },
    Action { act: Act::Save, name: "Save", keys: &[cmd(Key::S)], tip: "Write the scene, with your edits, back to its file, along with the camera where it is now and every render setting: the file opens as you left it." },
    Action { act: Act::SaveAs, name: "Save as…", keys: &[cmd_shift(Key::S)], tip: "Write the scene, the camera and every render setting to a new file, and go on editing that one." },
    Action {
        act: Act::QuickSave,
        name: "Quick save",
        keys: &[key(Key::F5)],
        tip: "Keep everything as it is now, in one slot (the quick save file in Preferences; saves/quicksave.json by default): the scene with your unsaved edits, the camera exactly where it is and every render setting. F9 brings it back, after a restart too.",
    },
    Action {
        act: Act::QuickLoad,
        name: "Quick load",
        keys: &[key(Key::F9)],
        tip: "Back to the quick save (F5): its scene, camera and render settings. Saving then writes the quick save, not the file it came from. With unsaved edits it asks a second time.",
    },
    Action { act: Act::Revert, name: "Revert", keys: &[cmd(Key::R)], tip: "Load the file again from disk. With unsaved edits it asks a second time, since they would be lost." },
    Action {
        act: Act::Recover,
        name: "Recover unsaved edits",
        keys: &[],
        tip: "This scene had edits that were not saved when it was last closed (or the program stopped). They were kept: this puts the scene back as it was then, with them, still unsaved. With unsaved edits of now it asks a second time. Saving the scene as it is gives the kept ones up.",
    },
    Action { act: Act::Screenshot, name: "Screenshot", keys: &[key(Key::P), key(Key::F12)], tip: "Save a PNG in the screenshots folder (Preferences; ray in your Pictures folder by default): the 3D view, rendered whole first at full quality (the scene holds still a moment while every pixel gathers the samples set in Preferences; 256 by default), or the whole window as it is with File > Screenshots include the interface. The picture carries the moment: the scene with your unsaved edits, the camera exactly, every setting and the walker. Open it (File > Open) to come back to it." },
    Action {
        act: Act::Record,
        name: "Record video",
        keys: &[key(Key::F10)],
        tip: "Start or stop recording the window as a video in the videos folder (~/Videos; Preferences change it): the interface, the pointer, game mode, whatever shows; with the microphone too when that is on (Preferences > Recording, or the File menu). The title bar shows the time while it records.",
    },
    Action {
        act: Act::RecordAround,
        name: "Record once around",
        keys: &[],
        tip: "A turntable video, in one go: the camera goes once round the selection (or what is in the middle of the view) while every frame of the turn is rendered whole (a steady recording, at the preferences' size and samples a frame), eight seconds of video that ends by itself and loops without a seam. F10 stops it early.",
    },
    Action { act: Act::Undo, name: "Undo", keys: &[cmd(Key::Z)], tip: "Take back the last edit (also what the physics moved)." },
    Action { act: Act::Redo, name: "Redo", keys: &[cmd_shift(Key::Z), cmd(Key::Y)], tip: "Do again what Undo took back." },
    Action { act: Act::Duplicate, name: "Duplicate", keys: &[cmd(Key::D)], tip: "Copy the selected object (or part) next to it; several keep their arrangement, and the copies are selected." },
    Action { act: Act::Delete, name: "Delete", keys: &[key(Key::Delete)], tip: "Remove what is selected, objects or parts (a combinator keeps at least one child)." },
    Action {
        act: Act::Copy,
        name: "Copy",
        keys: &[cmd(Key::C)],
        tip: "Copy the selected object (or part) to the clipboard, as its JSON: Paste adds it to this scene or to another, and it pastes into a text file as it would stand in a scene file. Several are copied as a list, each where it stands.",
    },
    Action { act: Act::Cut, name: "Cut", keys: &[cmd(Key::X)], tip: "Copy the selected object (or part) to the clipboard and take it out of the scene." },
    Action {
        act: Act::Paste,
        name: "Paste",
        keys: &[cmd(Key::V)],
        tip: "Add the object on the clipboard to the scene: one copied here or in another scene, or an object's JSON from anywhere (a list of them adds them all). One that would stand where an object stands already goes a little aside; the others go where they were copied.",
    },
    Action {
        act: Act::Deselect,
        name: "Deselect",
        keys: &[cmd_shift(Key::A)],
        tip: "Select nothing: the outline and the handles go. Esc does the same once no window is open, and so does a click on empty sky; inside a room every click lands on something.",
    },
    Action { act: Act::SelectAll, name: "Select all", keys: &[cmd(Key::A)], tip: "Every object in the list that shows, the ground too. Shift + click (or Ctrl + click) in the view or in the list takes one away again, or adds one; Ctrl + drag in the view adds what is in the box you draw." },
    Action { act: Act::Up, name: "Select what it is in", keys: &[key(Key::Backspace)], tip: "From a part to the group or shape it is in, and from there further up to the whole object: a click in the view selects the part under the cursor, and the handles are those of what is selected." },
    Action { act: Act::Next, name: "Select next", keys: &[key(Key::PageDown)], tip: "The next object in the list (with a part of one selected, the next part). The full stop key frames it; Ctrl+K and a name selects any object." },
    Action { act: Act::Previous, name: "Select previous", keys: &[key(Key::PageUp)], tip: "The previous object in the list (with a part of one selected, the previous part)." },
    Action {
        act: Act::Group,
        name: "Group selection",
        keys: &[cmd(Key::G)],
        tip: "Put the objects selected into one group, where they stand: it moves, falls and is picked up as one. Members of a group go into a group within it. Take apart undoes it.",
    },
    Action { act: Act::TakeApart, name: "Take apart", keys: &[cmd_shift(Key::G)], tip: "Make the members of the group selected objects of their own again, where they are, with the material and settings they had from it." },
    Action { act: Act::Hide, name: "Hide selection", keys: &[cmd(Key::H)], tip: "Hide what is selected (left out of the scene, as with the eye in the list), or show it again when all of it is hidden." },
    Action { act: Act::Lock, name: "Lock selection", keys: &[cmd(Key::L)], tip: "Hold the objects selected in place: they are not picked up, do not fall and are not knocked about. Again, when all of them are locked, lets them go." },
    Action { act: Act::Repeat, name: "Repeat…", keys: &[], tip: "A row of copies of what is selected, each further than the last by the same offset: how many and how far is asked." },
    Action { act: Act::SetDown, name: "Set down", keys: &[key(Key::End)], tip: "Move each object selected straight down until it touches what is below it, as it stands: it does not fall over, bounce or slide. One sunk into the ground comes up onto it. Water is not stood on: it goes to the bottom." },
    Action { act: Act::Drop, name: "Drop selection", keys: &[], tip: "Let what is selected fall and settle under the physics, as Drop all does everything." },
    Action {
        act: Act::DropAll,
        name: "Drop all",
        keys: &[],
        tip: "Let every object that can move fall and settle under the physics (and float or sink in water). Locked objects, terrain and water stay put.",
    },
    Action {
        act: Act::Reset,
        name: "Reset scene",
        keys: &[],
        tip: "Put the scene back as it was opened: undoes every edit and everything the physics moved, and returns to the start view. Undo brings it all back.",
    },
    Action {
        act: Act::Pause,
        name: "Pause",
        keys: &[key(Key::Z)],
        tip: "Hold the scene still, or let it go on: emitters, falling and floating objects and the water's waves stop where they are, while the camera (and game mode's walker) stay free. A scene that never settles, with a fountain running or a sea moving, then gathers its samples: smooth edges, a path-traced picture without grain, depth of field. The handles still move things; picking one up to carry it waits for the scene to go on.",
    },
    Action { act: Act::Frame, name: "Frame selection", keys: &[key(Key::Period)], tip: "Point the camera at what is selected, from a distance that fits it; with nothing selected, at everything in the scene (the ground apart)." },
    Action { act: Act::StartView, name: "Start view", keys: &[key(Key::Home)], tip: "Back to the view the scene was opened or last saved with." },
    Action {
        act: Act::GoAround,
        name: "Go once around",
        keys: &[],
        tip: "The camera goes once round the selection (or, with nothing selected, what is in the middle of the view) in eight seconds at an even pace, looking at it throughout: a turntable. A fly key or a drag in the view takes the camera back. Recorded (F10; steady, for a slow scene), it is a loop.",
    },
    Action {
        act: Act::GetOut,
        name: "Get out",
        keys: &[key(Key::O)],
        tip: "Out of whatever the camera is inside (the view goes black) or the walker is stuck in: to the nearest place with room around it. For the camera that is a tenth of a second's flying at the fly speed ([ ] change it), for the walker its body.",
    },
    Action {
        act: Act::Game,
        name: "Game mode",
        keys: &[key(Key::Tab)],
        tip: "Walk around inside the scene, first person, with the interface gone: W A S D walk, Shift runs, Space jumps (Shift runs; tapped while moving, it keeps running), in water you walk the bottom or float and swim (Space kicks up, looking down dives; under water you swim where you look; swim into a ledge to climb out), the left mouse button is a gravity gun (hold to charge, let go to send what is under the crosshair flying), the right mouse button fires a rocket pack (it builds up; look down to lean forward), R and F grow and shrink you, the mouse looks. You start where the camera is, sized to fit; Tab or Esc comes back here with the camera where you were.",
    },
    Action { act: Act::Panels, name: "Hide panels", keys: &[shift(Key::Tab)], tip: "Hide every panel for a clear view, or show them again." },
    Action { act: Act::Heat, name: "Cost heat map", keys: &[key(Key::H)], tip: "Show how many CPU cycles each pixel took instead of the image: bright = expensive." },
    Action {
        act: Act::Outline,
        name: "Selection outline",
        keys: &[key(Key::U)],
        tip: "Show or hide the outline round what is selected, in the view: the selection and its handles stay. Game mode and a video rendered a frame at a time never show it.",
    },
    Action {
        act: Act::Isolate,
        name: "Isolate selection",
        keys: &[key(Key::I)],
        tip: "Show what is selected alone, everything else out of the picture, to work on it (under the headlight, since the scene's lamps are out of the picture too); again to show everything. Only the view changes: the scene, its undo history and what Save writes are as they were, and the physics goes on with everything in it. A screenshot is of what the view shows.",
    },
    Action { act: Act::Device, name: "Next device", keys: &[key(Key::G)], tip: "Trace on GPU + CPU, the GPU only, or the CPU only (in turn)." },
    Action { act: Act::Tool, name: "Next handle tool", keys: &[key(Key::T)], tip: "The selection's handles: move, rotate, scale (in turn)." },
    Action { act: Act::Library, name: "Material library", keys: &[key(Key::M)], tip: "Every material on a sphere: click one to give it to the selection; right-click to rename, describe or delete it." },
    Action { act: Act::Modifiers, name: "Modifiers", keys: &[key(Key::K)], tip: "Twist, bend, ripples, bumps, bricks...: each on a sample block; click one to apply it to the selection." },
    Action { act: Act::Headlight, name: "Headlight", keys: &[key(Key::L)], tip: "A light at the camera, on or off: it lights whatever you look at (inside objects, a fractal's crevices). Its strength is in Render > Lighting." },
    Action { act: Act::Sound, name: "Sound", keys: &[key(Key::N)], tip: "Hear the scene, or not: blows, splashes, steps, the wind and the waves. How loud is in Preferences > Sound." },
    Action { act: Act::Palette, name: "Find a command…", keys: &[cmd(Key::K)], tip: "Type a few letters of any command, render mode, look, shape to add or object to select; Enter runs the one that is lit, the arrows choose another." },
    Action { act: Act::Help, name: "Help", keys: &[key(Key::F1)], tip: "Every shape, parameter, material setting and control." },
    Action {
        act: Act::Preferences,
        name: "Preferences…",
        keys: &[cmd(Key::Comma)],
        tip: "Settings for every scene: where recordings, screenshots and the quick save go, the microphone and video quality, reloading a changed file, mouse look, the interface's size, the CPU share for rendering. Kept in ~/.config/ray/config.json.",
    },
];

pub fn get(act: Act) -> &'static Action {
    ACTIONS.iter().find(|a| a.act == act).expect("every Act is in ACTIONS")
}

/// The keys of an action as text ("Ctrl+Shift+S / Ctrl+Y").
pub fn keys_text(ctx: &egui::Context, a: &Action) -> String {
    a.keys.iter().map(|k| ctx.format_shortcut(k)).collect::<Vec<_>>().join(" / ")
}

/// The actions whose key went down this frame, with longer chords first (so
/// Ctrl+Shift+S is not taken for Ctrl+S).
pub fn pressed(ctx: &egui::Context) -> Vec<Act> {
    let mut all: Vec<(&Action, &Ks)> = ACTIONS.iter().flat_map(|a| a.keys.iter().map(move |k| (a, k))).collect();
    let weight = |m: Modifiers| m.command as u8 + m.ctrl as u8 + m.shift as u8 + m.alt as u8;
    all.sort_by_key(|(_, k)| std::cmp::Reverse(weight(k.modifiers)));
    let mut out = Vec::new();
    for (a, k) in all {
        // once per press: a held key repeats (held, F9 asked to discard
        // the edits and then said yes itself; P wrote a screenshot a repeat)
        let repeat = ctx.input(|i| {
            i.events.iter().any(|e| matches!(e, egui::Event::Key { key, pressed: true, repeat: true, modifiers, .. } if *key == k.logical_key && modifiers.matches_logically(k.modifiers)))
        });
        if ctx.input_mut(|i| i.consume_shortcut(k)) && !repeat && !out.contains(&a.act) {
            out.push(a.act);
        }
    }
    out
}

/// The commands that are the hands' alone, not the MCP's run_command's: the
/// clipboard is the user's (a remote Paste would put whatever is on it into
/// the scene, a remote Copy would replace it).
pub const HANDS_ONLY: &[Act] = &[Act::Copy, Act::Cut, Act::Paste];

/// A command's name for the MCP's run_command: its menu name in snake case
/// ("Record video" -> record_video, "Open…" -> open).
pub fn command_name(a: &Action) -> String {
    a.name.trim_end_matches('…').to_lowercase().replace([' ', '-'], "_")
}

/// The command `name` (as command_name gives it; case and … do not matter).
pub fn by_command(name: &str) -> Option<&'static Action> {
    let want = name.trim().trim_end_matches('…').to_lowercase().replace([' ', '-'], "_");
    ACTIONS.iter().find(|a| command_name(a) == want && !HANDS_ONLY.contains(&a.act))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every command has a name of its own for the MCP's run_command, which
    /// finds it again, however it is written.
    #[test]
    fn commands_have_names() {
        let names: Vec<String> = ACTIONS.iter().map(command_name).collect();
        for (i, n) in names.iter().enumerate() {
            assert!(!n.is_empty() && n.chars().all(|c| c.is_ascii_lowercase() || c == '_'), "'{n}'");
            assert!(!names[..i].contains(n), "'{n}' twice");
            assert!(HANDS_ONLY.contains(&ACTIONS[i].act) || by_command(n).is_some_and(|a| a.act == ACTIONS[i].act), "'{n}' not found again");
        }
        assert!(by_command("Record video").is_some_and(|a| a.act == Act::Record));
        assert!(by_command("open…").is_some_and(|a| a.act == Act::Open));
        assert!(by_command("fly").is_none());
        // (the clipboard's commands are not for a remote)
        assert!(by_command("paste").is_none() && by_command("copy").is_none() && by_command("cut").is_none());
    }
}

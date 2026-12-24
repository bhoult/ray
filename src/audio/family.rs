//! What a thing sounds made of: a family of materials, told from the
//! material's name where that says it, else from its properties, and how each
//! family rings when struck.

use crate::scene::{Material, tex};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Family {
    Stone,
    Wood,
    Metal,
    Glass,
    Ceramic,
    Rubber,
    Plastic,
    /// earth, sand, grass, cloth: a thud and a rustle, nothing that rings
    Soft,
}

/// The modes a struck thing rings in, as multiples of its lowest; that one's
/// pitch for a thing a metre across (Hz) and how long it takes to die away
/// by 60 dB (seconds); how much faster the high modes die (the share of the
/// decay rate a multiple adds); how hard its surface is (0..1: hard ones are
/// struck in a shorter moment, which is brighter); and the noise of the
/// blow itself, its loudness against the ring and its pitch (Hz).
pub struct Ring {
    pub modes: &'static [f32],
    pub pitch: f32,
    pub decay: f32,
    pub damping: f32,
    pub hard: f32,
    pub noise: f32,
    pub noise_pitch: f32,
}

impl Family {
    #[cfg(test)]
    pub const ALL: [Family; 8] = [Family::Stone, Family::Wood, Family::Metal, Family::Glass, Family::Ceramic, Family::Rubber, Family::Plastic, Family::Soft];

    pub fn ring(self) -> Ring {
        let r = |modes, pitch, decay, damping, hard, noise, noise_pitch| Ring { modes, pitch, decay, damping, hard, noise, noise_pitch };
        match self {
            // (a free bar's modes for metal and wood, wood's damped at
            // once; a plate's for glass and ceramic; a block's for stone)
            Family::Stone => r(&[1.0, 1.52, 2.13, 2.94, 3.71], 330.0, 0.11, 0.35, 0.85, 0.7, 1500.0),
            Family::Wood => r(&[1.0, 2.57, 4.95, 7.1], 190.0, 0.16, 0.45, 0.5, 0.35, 900.0),
            Family::Metal => r(&[1.0, 2.76, 5.40, 8.93, 13.34, 1.51, 3.87], 280.0, 1.7, 0.10, 0.95, 0.12, 3200.0),
            Family::Glass => r(&[1.0, 2.32, 4.25, 6.63, 9.38, 1.73], 620.0, 0.65, 0.12, 1.0, 0.15, 5000.0),
            Family::Ceramic => r(&[1.0, 2.05, 3.42, 5.10, 7.3], 480.0, 0.26, 0.2, 0.9, 0.25, 3000.0),
            Family::Rubber => r(&[1.0, 1.9], 95.0, 0.13, 0.9, 0.08, 0.25, 260.0),
            Family::Plastic => r(&[1.0, 1.83, 2.91, 4.2], 260.0, 0.075, 0.5, 0.45, 0.4, 1300.0),
            Family::Soft => r(&[1.0, 1.6], 62.0, 0.07, 1.0, 0.1, 1.0, 480.0),
        }
    }

    /// The family a name says, if it says one ("rusty iron", "floorboards").
    pub fn by_name(name: &str) -> Option<Family> {
        let name = name.to_lowercase();
        let has = |words: &[&str]| {
            words.iter().any(|w| {
                // (a short word only as a word of its own: "tin" is not in
                // "tinted", nor "oak" in "cloak")
                if w.len() >= 5 { name.contains(w) } else { name.split(|c: char| !c.is_alphabetic()).any(|t| t == *w || t.strip_suffix('s') == Some(w)) }
            })
        };
        const NAMES: [(Family, &[&str]); 8] = [
            (Family::Rubber, &["rubber", "tyre", "tire", "duck", "beach ball"]),
            (Family::Glass, &["glass", "crystal", "ruby", "emerald", "sapphire", "diamond", "goblet", "bottle", "ice", "pane", "amber"]),
            (Family::Ceramic, &["ceramic", "porcelain", "glaze", "clay", "terracotta", "tile", "china"]),
            (Family::Metal, &["metal", "iron", "steel", "chrome", "brass", "bronze", "gold", "silver", "copper", "alumin", "tin", "lead", "mirror", "kettle"]),
            (Family::Wood, &["wood", "wooden", "plank", "timber", "oak", "walnut", "pine", "crate", "domino", "board", "floorboard", "log", "bark", "trunk", "post", "wicker", "deck", "bamboo"]),
            (Family::Plastic, &["plastic", "vinyl", "nylon", "paint", "candy"]),
            (Family::Soft, &["grass", "sand", "soil", "earth", "mud", "forest floor", "moss", "snow", "leaf", "leave", "leaves", "needle", "canvas", "cloth", "linen", "wool", "rope", "lichen", "wax", "rug", "carpet"]),
            (Family::Stone, &["stone", "marble", "granite", "rock", "concrete", "brick", "cobble", "asphalt", "pavement", "slate", "plaster", "basin", "lava", "bone"]),
        ];
        NAMES.iter().find(|(_, words)| has(words)).map(|(f, _)| *f)
    }

    /// The family of a material (of a thing named `object`): what its name
    /// says, or its metal and its glass, or the thing's name, or its
    /// pattern; else plain things are plastic, and what never moves
    /// (`fixed`: a floor, a wall) stone.
    pub fn of(m: Option<&Material>, object: &str, fixed: bool) -> Family {
        let plain = if fixed { Family::Stone } else { Family::Plastic };
        let Some(m) = m else { return Family::by_name(object).unwrap_or(plain) };
        if let Some(f) = Family::by_name(&m.name) {
            return f;
        }
        if m.transmission > 0.5 {
            return Family::Glass;
        }
        if m.metallic > 0.5 {
            return Family::Metal;
        }
        if let Some(f) = Family::by_name(object) {
            return f;
        }
        match tex::PATTERNS.iter().find(|p| p.1 == m.tex).map_or("none", |p| p.0) {
            "wood" => Family::Wood,
            "marble" | "bricks" | "cells" | "cracks" => Family::Stone,
            _ => plain,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_say_what_things_are_made_of() {
        for (name, f) in [
            ("rusty iron", Family::Metal),
            ("frosted glass", Family::Glass),
            ("blue rubber", Family::Rubber),
            ("floorboards", Family::Wood),
            ("crate", Family::Wood),
            ("white marble", Family::Stone),
            ("forest floor", Family::Soft),
            ("red plastic", Family::Plastic),
            ("glazed ceramic", Family::Ceramic),
            ("rocks", Family::Stone),
            ("wooden table", Family::Wood),
        ] {
            assert_eq!(Family::by_name(name), Some(f), "{name}");
        }
        for name in ["tinted", "cloak", "blue", "", "#3"] {
            assert_eq!(Family::by_name(name), None, "{name}");
        }
        assert_eq!(Family::of(None, "", true), Family::Stone);
        assert_eq!(Family::of(None, "", false), Family::Plastic);
    }
}

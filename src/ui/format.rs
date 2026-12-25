//! The scene format as an assistant reads it: what it needs to build most
//! things in a page, and the rest by name (`describe_scene_format`). All of
//! it at once is 110,000 characters, of which the fractals are four fifths:
//! more than an assistant is shown of any one answer, so it never saw any.

use super::{schema, words};
use crate::scene::tex;
use serde_json::{Map, Value, json};
use std::fmt::Write;

/// How things are said, for the whole format.
const CONVENTIONS: &str = "Units are metres; y is up. A scene object is a JSON node with a \"type\". Its \"position\" [x,y,z] places its origin (shapes are centred on it; a cylinder or box spans height/2 above and below). \"rotation\" is [x,y,z] in degrees, applied x first, then y, then z. \"scale\" is uniform. Build compound objects (a vehicle, a house) as one \"union\" node with \"children\": each child has its own position/rotation relative to the union, and the whole moves as one body. \"smooth\" on a union blends children; leave it 0 for hard joins. \"difference\" carves later children out of the first. NURBS surfaces (\"nurbs\", \"revolve\") are exact as objects of their own; in a union or under a modifier they are met by their distance. Materials: \"material\" is a scene material's name or a full material object.";

const FIRST: &str = "\
SCENE FORMAT
Metres, y up. Left is -x, right +x, front +z, back -z (a camera at yaw 0 looks along -z, at a thing's front). A node: {\"type\", \"name\", \"position\": [x,y,z], \"rotation\": [x,y,z] degrees (x first, then y, then z), \"scale\", \"material\", and the shape's own fields}. A shape is centred on its position: a box 0.7 high standing on y 0 has position y 0.35. Name every object and every part you may want to change: tools take \"cart\" or, for a part of it, \"cart/left wheel\".
One thing of several parts: a \"union\" with \"children\" in its own coordinates (put its origin where it stands, at the bottom). \"difference\" carves the later children out of the first (a window: a box thicker than the wall). A group keeps whole objects together. water, terrain, cloud and group are top level or in a group, never in a union; emitter top level only.
A wheel is a cylinder (or torus) with rotation [90,0,0]: its axle then lies along z; [0,0,90]: along x.

PLACING (add_object, add_objects, update_object work the heights out)
A top-level node may have \"place\": {\"on\": \"table\"}, {\"on\": true} (what is below it), {\"under\": \"ceiling\"}, {\"against\": \"back wall\"}, {\"against\": \"table\", \"side\": \"left\", \"gap\": 0.1}, {\"on\": \"floor\", \"against\": \"back wall\"}. Its position then says where along the others (left out: the middle); a node may be placed on one before it in the same call. The gap is to the wall where there is one. \"on\" a thing comes down onto its top; for a shelf name the board ({\"on\": \"bookcase/middle board\"}) or give a height just above it (position y). Answers say what an object touches, and what floats or has sunk in (what is meant to stand in the ground: \"locked\": true ends that); of several with the same name \"apple #15\" (its index) is one.
A new scene has a flat ground called \"floor\" at y 0, 2 km wide: build on it, or delete it first.
";

/// (one call's nodes; `the_pages_example_is_sound` in check.rs builds them)
pub const EXAMPLE: &str = r#"[
{"type":"union","name":"table","place":{"on":true},"position":[0,0,-0.5],"material":{"color":[0.3,0.17,0.08],"roughness":0.5},"children":[
 {"type":"box","name":"top","size":[1.2,0.04,0.7],"position":[0,0.73,0],"rounding":0.005},
 {"type":"mirror","axes":"xz","child":{"type":"box","size":[0.05,0.71,0.05],"position":[0.55,0.355,0.3]}}]},
{"type":"union","name":"lamp","place":{"on":"table"},"position":[0.4,0,-0.6],"children":[
 {"type":"cylinder","name":"foot","radius":0.07,"height":0.02,"position":[0,0.01,0],"material":"brushed steel"},
 {"type":"cylinder","name":"stem","radius":0.008,"height":0.3,"position":[0,0.17,0],"material":"brushed steel"},
 {"type":"sphere","name":"bulb","radius":0.03,"position":[0,0.34,0],"material":{"color":[1,0.8,0.6],"emission":[600,420,260]}}]},
{"type":"sphere","name":"apple","radius":0.04,"position":[-0.2,0,-0.4],"place":{"on":"table"},"material":{"color":[0.45,0.03,0.02],"roughness":0.3}}
]"#;

const MATERIALS: &str = "\
MATERIAL: a scene material's name, a library one's (copied into the scene by itself), or an object: color [r,g,b] 0..1, roughness 0..1, metallic 0..1, emission [r,g,b], transmission 0..1 (glass 1, ior 1.5), texture with color2, texture_scale (per metre), roughness2, warp, bump, space (\"object\", or \"world\" for floors).
Colours are linear light, darker than a paint chart's: grass [0.05,0.12,0.03], leaves [0.03,0.09,0.02], wood [0.3,0.17,0.08], brick [0.35,0.12,0.07], white wall [0.75,0.73,0.7].
Anything with emission lights what is round it: a lamp that lights a room at night is a sphere of radius 0.05 at about [600,430,250] (half the radius: four times that), a third of it by day; a sign or a screen 1 to 5. A bulb inside a closed shade gives no light: leave the shade open below.
\"wood\" (oak, walnut) has its rings round the y axis of the whole object: circles on a table top. For grain along boards lay the object on its side, its y along them. A deck, 13 boards 3 m long: {\"type\":\"repeat\",\"rotation\":[90,0,0],\"period\":[0.15,0,0],\"count\":[6,0,0],\"child\":{\"type\":\"box\",\"size\":[0.14,3,0.04]},\"material\":{\"color\":[0.3,0.17,0.08],\"color2\":[0.17,0.09,0.04],\"texture\":\"wood\",\"texture_scale\":4}}. \"bricks\" are blocks of 2 by 0.5 m at texture_scale 1, of 25 by 6 cm at 8.
";

/// A default as the short list writes it: 0.1, not 0.10000000149011612.
fn plain(d: &str) -> String {
    let Ok(mut v) = serde_json::from_str::<Value>(d) else { return d.to_string() };
    crate::mcp::plain(&mut v);
    let d = v.to_string().replace(".0,", ",").replace(".0]", "]");
    d.strip_suffix(".0").map(str::to_string).unwrap_or(d)
}

/// The first of what a description says, in a line.
fn gist(desc: &str, most: usize) -> &str {
    let end = [". ", ": ", " ("].iter().filter_map(|s| desc.find(s)).filter(|&i| i > 12).min().unwrap_or(desc.len());
    let s = desc[..end].trim_end_matches('.');
    match s.char_indices().nth(most) {
        Some((i, _)) => s[..i].rsplit_once(' ').map_or(&s[..i], |x| x.0),
        None => s,
    }
}

/// The page read first.
pub fn page(library: &[String], own: &[String]) -> String {
    let mut t = format!("{FIRST}\nEXAMPLE (add_objects nodes)\n{EXAMPLE}\n\nSHAPES (field=default; without one: needed, or worked out)\n");
    for s in schema::SHAPES.iter().filter(|s| s.category != "Fractals") {
        let _ = write!(t, "{}", s.ty);
        const MOST: usize = 8;
        for (f, _) in s.fields.iter().take(MOST) {
            let d = schema::default_of(s.ty, f);
            let _ = match d.as_str() {
                "auto" | "required" => write!(t, " {f}"),
                "(node)" => write!(t, " {f}"),
                d if d.ends_with(" items)") => write!(t, " {f}"),
                d => write!(t, " {f}={}", plain(d)),
            };
        }
        let _ = writeln!(t, "{}: {}", if s.fields.len() > MOST { " ..." } else { "" }, gist(s.desc, 100));
    }
    let fractals = schema::shapes().iter().filter(|s| s.category.starts_with("Fractals")).count();
    let _ = writeln!(t, "and {fractals} fractals (about: [\"fractals\"])\n");
    t += MATERIALS;
    let _ = writeln!(t, "Textures: {}.", tex::PATTERNS.iter().map(|p| p.0).filter(|p| !["none", "terrain", "water", "orbit"].contains(p)).collect::<Vec<_>>().join(", "));
    let _ = writeln!(t, "Library: {}.", library.join(", "));
    if !own.is_empty() {
        let _ = writeln!(t, "The scene's own: {}.", own.join(", "));
    }
    t += "\nENVIRONMENT (set_environment): sky \"day\" / \"stars\" / \"off\", sun_azimuth (degrees from -z toward +x: 90 is from the right, 180 from the front), sun_elevation, time_of_day 0..24 (6 sunrise, 18 sunset; those two are then the sun's place at 12), sun_level and ambient_level (1 as it is), clouds 0..1, rain 0..1, wetness 0..1 (0.8: after rain), fog_density, haze_density.\n";
    t += "\nMORE: about: a list of shapes (every field, with an example), \"materials\", \"textures\", \"environment\", \"objects\" (friction, mass, locked...), \"fractals\", or \"all\" (110,000 characters).";
    t
}

fn table(of: &[(&str, &str)]) -> Value {
    Value::Object(of.iter().map(|(k, d)| (k.to_string(), Value::from(*d))).collect::<Map<_, _>>())
}

/// Everything told of a shape.
fn shape(s: &schema::ShapeInfo) -> Value {
    json!({
        "type": s.ty,
        "category": s.category,
        "description": s.desc,
        "example": serde_json::from_str::<Value>(s.new).unwrap_or(Value::Null),
        "fields": table(s.fields),
    })
}

/// These parts of it, in full.
pub fn about(names: &[&str]) -> Result<Value, String> {
    let mut out = Map::new();
    for &n in names {
        let v = match n.to_lowercase().as_str() {
            "all" => return Ok(all()),
            "materials" | "material" => table(schema::MATERIAL),
            "textures" | "texture" | "patterns" => table(&tex::PATTERNS.map(|p| (p.0, p.2))),
            "environment" => table(schema::ENVIRONMENT),
            "objects" | "object" | "common" => table(schema::COMMON),
            "fractals" | "fractal" => Value::Object(schema::shapes().iter().filter(|s| s.category.starts_with("Fractals")).map(|s| (s.ty.to_string(), gist(s.desc, 70).into())).collect()),
            ty => match schema::shape(ty) {
                Some(s) => {
                    let mut v = shape(s);
                    let defaults: Map<String, Value> = s.fields.iter().map(|(f, _)| (f.to_string(), schema::default_of(s.ty, f))).filter(|(_, d)| !matches!(d.as_str(), "auto" | "required")).map(|(f, d)| (f, serde_json::from_str(&d).unwrap_or(d.into()))).collect();
                    v["defaults"] = Value::Object(defaults);
                    v
                }
                None => {
                    let known = schema::shapes().iter().map(|s| s.ty).chain(["materials", "textures", "environment", "objects", "fractals", "all"]);
                    let near = words::nearest(n, known).map_or(String::new(), |n| format!(" (did you mean '{n}'?)"));
                    return Err(format!("nothing about '{n}'{near}: a shape, \"materials\", \"textures\", \"environment\", \"objects\", \"fractals\" or \"all\""));
                }
            },
        };
        out.insert(n.to_string(), v);
    }
    Ok(Value::Object(out))
}

/// The whole of it: every shape type with its fields and an example, the
/// fields every object has, and the material's and the environment's.
pub fn all() -> Value {
    json!({
        "conventions": CONVENTIONS,
        "shapes": schema::shapes().iter().map(shape).collect::<Vec<_>>(),
        "object_fields": table(schema::COMMON),
        "material_fields": table(schema::MATERIAL),
        "environment_fields": table(schema::ENVIRONMENT),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The page is short enough to be shown whole, tells every shape but the
    /// fractals and every texture there is a use for, and the rest is there
    /// by name.
    #[test]
    fn a_page_and_the_rest_by_name() {
        let library: Vec<String> = ["oak", "glass"].map(String::from).to_vec();
        let t = page(&library, &["my red".into()]);
        println!("{t}\n{} characters", t.len());
        assert!(t.len() < 10_000, "{} characters", t.len());
        for s in schema::SHAPES.iter().filter(|s| s.category != "Fractals") {
            assert!(t.contains(&format!("\n{}", s.ty)), "{}", s.ty);
        }
        for w in ["box size=[1,1,1] rounding=0:", "bricks", "my red", "Library: oak, glass."] {
            assert!(t.contains(w), "{w}");
        }
        // (the deck in it is one: 13 boards, 3 m long, lying flat)
        let deck = MATERIALS.split_once("3 m long: ").unwrap().1;
        let deck = serde_json::Deserializer::from_str(deck).into_iter::<Value>().next().unwrap().unwrap();
        let s = crate::scene::Scene::from_value(&json!({ "objects": [deck] }), &mut Default::default()).unwrap();
        let size = s.objects[0].aabb.size();
        assert!(s.problems.is_empty() && (size.x - 1.94).abs() < 0.02 && (size.y - 0.04).abs() < 0.01 && (size.z - 3.0).abs() < 0.01, "{size:?}");
        let v = about(&["box", "materials", "fractals"]).unwrap();
        assert_eq!(v["box"]["defaults"]["size"], json!([1.0, 1.0, 1.0]));
        assert!(v["materials"]["roughness"].is_string() && v["fractals"]["mandelbulb"].is_string());
        assert!(about(&["cube"]).unwrap_err().contains("'box'"));
        let all = about(&["all"]).unwrap();
        assert_eq!(all["shapes"].as_array().unwrap().len(), schema::shapes().len());
        assert!(all["conventions"].is_string() && all["object_fields"].is_object() && all["environment_fields"].is_object());
    }
}

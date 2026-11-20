<p align="center"><img src="docs/images/logo.jpg" alt="ray: mesh-free ray tracing of pure math (SDFs, fractals, NURBS) on the CPU and the GPU"></p>

<p align="center">Made by Claude Opus 5.5, instigated by <a href="https://hoult.co">Brandon Hoult</a>.</p>

<p align="center">Dedicated to <a href="https://www.povray.org/">POV-Ray</a> and <a href="https://www.fractint.org/">Fractint</a>, which gave me thousands of hours of entertainment in the early '90s.</p>

<p align="center"><a href="https://drive.google.com/file/d/1k_OUvG_8LEdAwtTfD1yklZo6yg_-SzaS/view"><img src="docs/images/fractals-reel.avif" width="800" alt="Half a minute of the fractals, a different one every three seconds, each named; a link to the whole reel"></a></p>

An experiment in how complex a scene can get when it is made only of math: signed-distance shapes, fractals, noise heightfields, NURBS surfaces and analytic primitives, with no meshes, ray traced in real time. A JSON file describes the scene; the editor flies through it and edits it:
- every object's parameters, editable on click;
- procedural materials from a library, each assignment editable on its own;
- add and delete objects;
- drag and drop with physics, including floating, sinking and ripples in water;
- lights that are glowing objects (any material with emission), with soft shadows sized by the object;
- a day sky with a time of day (sunrise, sunset, night with a moon and twinkling stars), a night sky of stars, or none;
- volume clouds (Add > Landscape > cloud), billowing and wispy, lit through (silver linings toward the sun, pink from below at sunset), casting soft shadows;
- 3D fractal flames (Add > Fractals > flame): Scott Draves's flame algorithm in three dimensions, drawn by the chaos game into a grid of voxels and rendered as a volume that glows in its palette's colors, scatters the sun and casts soft shadows; 30 presets, from a comet and a spiral galaxy to a snowflake and a cobra, and a random flame for every seed ([docs/fractals/flame.md](docs/fractals/flame.md));
- 74 kinds of fractal surface (Add > Fractals, a submenu for each family): the Menger sponge, Mandelbulb and Mandelbox and the rest of the 3D fractal community's best-known formulas, and 13 made for ray by Claude, Anthropic's AI model; [docs/FRACTALS.md](docs/FRACTALS.md) gives each one's formula, origin, a picture and a 10-second animation, and a page to each of the 30 presets of one more type, the fractal flame (`flame`);
- NURBS surfaces (Add > Surfaces): free-form control nets and profiles turned about an axis (vases, glasses, an exact sphere or torus), hit exactly on their patches;
- the cost of every shape, and the CPU and GPU load over time;
- a settings panel for bounces, global illumination, anti-aliasing and the rest;
- a Reset scene button that puts everything back as it was opened (undoable), and Drop all, which lets every movable object fall and settle; with Edit > Physics on drop off (on at start), dropped and newly added objects stay where they are let go;
- handles on the selected object to move, rotate and scale it with the mouse;
- Open and Save as for scene files;
- an MCP server, so an AI assistant can build in the running viewer and look at the result (see [Driving the viewer from an AI assistant](#driving-the-viewer-from-an-ai-assistant-mcp)).

![The editor on the showcase scene: the Mandelbulb selected, with its parameters and its share of the frame's cost on the left, the render settings and timings on the right, and the CPU and GPU load below](docs/images/editor.jpg)

The renderer is the CPU ray marcher of [fraktal256-rs](../fraktal256-rs), generalised:

- **Taken over:**
  - the AVX2 8-lane SIMD types (`simd.rs`) and the octet-per-row tile pass;
  - the value noise with derivatives;
  - fraktal's eroded-fBm terrain (build, bilinear height and normal maps, cavity AO, the relaxed march with secant refinement, soft shadows, the rock / grass / snow / sand material);
  - the Menger distance estimator and the sphere tracing inside an object's bounds;
  - the water (waves, Fresnel, absorption, caustics);
  - the sky and fog;
  - the lighting model and the `trace2` reflection ray;
  - the bloom, edge AA and ACES composite;
  - the four palettes.
- **Left behind on purpose:** `no_std`, the hand-rolled runtime and thread pool, SDL, the 256 KB budget and the game. Those were the point of fraktal256-rs; this is an exploration tool, so it uses std, rayon, serde and eframe/egui.

The same renderer also runs on the GPU as a generated WGSL compute shader, and by default every frame is shared between the GPU and the CPU (see [GPU](#gpu)).

## Fractals

**[docs/FRACTALS.md](docs/FRACTALS.md)** is the fractal reference: an index of all 74 kinds of fractal surface ray draws and of the fractal flame's 30 presets, with a picture and a line on each, and a page for each (`docs/fractals/`) with its formula and distance estimate (or a flame's maps), where it came from, its parameters and pictures, and a 10-second animation of it (a looping preview on the page, linked to the full 1080p clip on Google Drive). The families:

- the classics: Menger sponge, Mandelbulb, Mandelbox, quaternion Julia, Sierpinski, Apollonian, kaleidoscopic IFS, pseudo-Kleinian;
- box folds: Amazing Surf, Kalibox, Mandalay box, Kaliset, bulb-box;
- bulbs: Juliabulb, Mandelbar, Burning Ship, the quadratic bulb, Benesi, Kosalos, Lambdabulb, sine-cosine bulb, Riemann spheres, Hopfbrot;
- algebras: quaternion Mandelbrot, Tetrabrot, hypercomplex, Aexion, Bristorbrot, Buffalo, Mandelcup, Quick-Dudley, Collatz, Newton;
- spheres and tori: the msltoe donut, Mandeltorus, spheretree, sphere clusters, Jos Leys's Kleinian, Schottky groups, a pseudo-Kleinian variant;
- geometric: Mosely snowflake, Vicsek, Cantor dust, Jerusalem cube, polyhedral kaleidoscopes, the Koch surface, a knotted rope of ropes;
- 4D slices: the Menger sponge, Sierpinski, Mandelbox and pseudo-Kleinian in four dimensions;
- more: Xenodreambuie, Benesi's pine tree, Makin, Ides, a distance IFS, msltoe's symmetric bulb, eiffie's bulb, Mandelnest;
- originals, made for ray by Claude (Anthropic's Claude Opus 5.5): Seifert Gasket, Indra's Cells, Zorich Pagodas, Labyrinth Sponge, Nil Staircase, Quasicrystal Rooms, Mayer Julia, Screw Sponge, Möbius Cathedral, Dirac Frost, Cusp Vaults, Alexander's Horned Sphere (drawn to any depth) and the Octet Truss of Trusses;
- fractal flames, one type (`flame`) with 30 presets, made for ray by Claude: wildfire, jellyfish, seahorse, rosebud, spiral, nautilus, bloom, dandelion, veil, comet, supernova, galaxy, saturn, cumulus, snowflake, pearl, cobra, anemone, starfish, diatom, fern, ivy, orchid, reeds, genie, lantern, pagoda, infinity, centurion and the Sierpinski tetrahedron ([docs/fractals/flame.md](docs/fractals/flame.md) gives the algorithm).

`saves/fractal-catalog.json` shows the 74 surfaces, a family to a row; `assets/flame-presets.json`, the flames.

## Gallery

Every picture is ray traced from a scene in `saves/` with no meshes, rendered headless (`tools/readme-images.sh` makes them all again).

<table>
<tr><td width="50%"><img src="docs/images/fractal-gallery.jpg" alt=""><br><sub>The fractal gallery: Menger sponge, Mandelbox, KIFS, Julia set, Mandelbulb, a cut sponge, Apollonian, Kleinian and Sierpinski (<code>fractals.json</code>)</sub></td><td width="50%"><img src="docs/images/sponge-window.jpg" alt=""><br><sub>Inside the Menger sponge, looking out of one of its windows at the gallery (<code>fractals3.json</code>)</sub></td></tr>
<tr><td width="50%"><img src="docs/images/sponge-corridors.jpg" alt=""><br><sub>Deeper in the sponge's corridors, with the headlight on</sub></td><td width="50%"><img src="docs/images/kleinian.jpg" alt=""><br><sub>Inside the Kleinian fractal, with the headlight on</sub></td></tr>
<tr><td width="50%"><img src="docs/images/fractal-catalog.jpg" alt=""><br><sub>The fractal catalog: all 74 kinds of fractal surface ray draws, a family to a row (<code>fractal-catalog.json</code>); <a href="docs/FRACTALS.md">docs/FRACTALS.md</a> gives each one's formula and origin</sub></td><td width="50%"><img src="docs/images/fractals/indra_cells.jpg" alt=""><br><sub>Indra's Cells, one of the fractals invented for ray by Claude (Anthropic's Claude Opus 5.5): the 120-cell's rooms, outside and in, each holding an inside-out copy of the whole</sub></td></tr>
<tr><td width="50%"><img src="docs/images/flames.jpg" alt=""><br><sub>3D fractal flames over a lake at sunset: seahorse, jellyfish, wildfire, spiral and nautilus, each a volume drawn by the chaos game (<code>flames.json</code>)</sub></td><td width="50%"><img src="docs/images/flame-presets.jpg" alt=""><br><sub>The 30 flame presets in their suggested palettes (<code>assets/flame-presets.json</code>); <a href="docs/fractals/flame.md">docs/fractals/flame.md</a> gives the algorithm, and <a href="docs/FRACTALS.md#fractal-flames">docs/FRACTALS.md</a> a page to each</sub></td></tr>
<tr><td width="50%"><img src="docs/images/bonsai.jpg" alt=""><br><sub>A bonsai on a sandbank at sunset: 341 branches and 2,574 leaves (<code>bonsai.json</code>)</sub></td><td width="50%"><img src="docs/images/glass-chess.jpg" alt=""><br><sub>A glass chess set on a walnut table at sunset: NURBS surfaces of revolution in clear and smoked glass (<code>glass.json</code>)</sub></td></tr>
<tr><td width="50%"><img src="docs/images/night-city.jpg" alt=""><br><sub>A city at the blue hour, its windows lit: about 1,500 shapes in groups by block (<code>night-city.json</code>)</sub></td><td width="50%"><img src="docs/images/clouds.jpg" alt=""><br><sub>Volume clouds over a valley, hot-air balloons with NURBS envelopes, and a paddle steamer (<code>clouds.json</code>)</sub></td></tr>
<tr><td width="50%"><img src="docs/images/island.jpg" alt=""><br><sub>A green island at sunset: a lighthouse lit on its headland, palms, a jetty and a sloop in the bay (<code>island.json</code>)</sub></td><td width="50%"><img src="docs/images/water.jpg" alt=""><br><sub>The sea: waves, refraction and caustics, with a pier, a rowing boat and buoys afloat (<code>water.json</code>)</sub></td></tr>
<tr><td width="50%"><img src="docs/images/nurbs.jpg" alt=""><br><sub>A still life by a window, every curve a NURBS surface traced exactly: a draped tablecloth, a glazed vase, a glass goblet, a bottle and a bowl (<code>nurbs.json</code>)</sub></td><td width="50%"><img src="docs/images/nurbs-booleans.jpg" alt=""><br><sub>NURBS surfaces in booleans: cut and blended like any other shape (<code>nurbs-booleans.json</code>)</sub></td></tr>
<tr><td width="50%"><img src="docs/images/cornell.jpg" alt=""><br><sub>The Cornell box, path traced: 400 samples a pixel (<code>cornell.json</code>)</sub></td><td width="50%"><img src="docs/images/materials.jpg" alt=""><br><sub>The procedural material library (<code>materials.json</code>)</sub></td></tr>
</table>

## Build and run

```
cargo build --release
target/release/ray saves/showcase.json
```

It needs an x86-64 CPU with AVX2 and FMA (`.cargo/config.toml` builds for x86-64-v3; the binary checks at startup), Rust 1.90, and Vulkan or GL for the window.

`tools/install-desktop.sh` adds ray to the desktop's applications (`~/.local/share/applications/ray.desktop`, running this checkout's release build from the checkout). The desktop finds that entry by the window's app id, `ray`, for its name and icon; without it GNOME lists the window as "Unknown". The icon, `assets/icon.png`, is a render of `assets/icon.json`.

| scene | |
| --- | --- |
| `showcase` | every kind of shape on a checkerboard floor, a fountain whose jet is an emitter, relief-carved columns |
| `night-city` | a city at the blue hour: every block a `group` of buildings whose lit windows are the `windows` pattern, sodium lamps on a wet avenue, a park, traffic you can throw (`tools/scenes/city.py` regenerates it, with another seed if you like) |
| `fractals` | a gallery of nine fractals on plinths, each coloured by its orbit trap; a Menger sponge cut along its diagonal by `slice` |
| `fractal-catalog` | every kind of fractal surface ray draws, 74 of them on plinths, a family to a row (see [docs/FRACTALS.md](docs/FRACTALS.md)). Its shader is big: the GPU takes about 45 s to compile it the first time (the CPU draws meanwhile), then ray's shader cache has it |
| `glass` | a glass chess set mid-game at sunset: NURBS pieces in clear and smoked glass |
| `nurbs` | a still life by a window: a draped NURBS tablecloth, vase, goblet, bottle, bowl of fruit, a candle |
| `clouds` | hot-air balloons (groups of a NURBS envelope, basket and ropes) among cumulus clouds over a lake; a paddle steamer whose funnel emits small clouds as smoke |
| `flames` | five 3D fractal flames over a lake at sunset, in five palettes: select one and change its preset, palette, glow or density, or set preset random and drag the seed |
| `night` | a campfire in a pine clearing under the moon: emitters send up sparks and smoke, a tent glows from the lantern inside |
| `sunbeams` | volumetric light: a stone hall in hazy air, the low sun falling through its tall windows in shafts crossed by the shadows of their tracery and the columns; a Menger sponge hangs in one beam, turned so that the light goes on through its tunnels as a lattice of small beams (`tools/scenes/sunbeams.py`) |
| `water` | the sea with floating and sinking things, a pier (a group), a rowing boat, buoys, and a dispenser that tosses rubber ducks into the waves |
| `physics` | a crate pyramid, a ball stack, a ring of dominoes, a seesaw, a ramp, and a Galton board fed by an emitter |
| `playground` | crates, dominoes, balls and lamps, and a cannon (an emitter) that fires at the crates |
| `vehicles` | two cars, a pickup truck and a cart (each one `union`) in a car park, with cones and a ramp |
| `bonsai` | a glass bonsai on a rock in a lake at sunset: trunk, roots, 341 branches, twigs and sprigs and a frosted jin are 348 NURBS tubes of glass in one group, the leaves in another (the trunk twisted, with an oval section), 2,574 small leaves of translucent green glass in five shades fill 198 pads, a sandbank under the island lets game mode's walker wade out of the lake, and the water moves (`tools/scenes/bonsai.py` builds it; another seed grows another tree) |
| `cornell` | the Cornell box, the classic test of global illumination: red and green walls, a ceiling light panel, mirror, glass and matte balls; path traced, so the walls' colours bleed onto the white surfaces and the glass ball focuses a caustic onto the floor (up to 4096 samples) |
| `materials` | materials on spheres and boxes; at the back, on steps, the newer patterns, bump maps, orbit traps and relief |
| `island` | a green island at sunset (a terrain with `island` set, so it sinks into a coastline with beaches): a lighthouse lit on its headland, the keeper's cottage, palms, a jetty and a sloop at anchor in the bay, an islet and a sea stack beyond |
| `landscape` | an eroded valley with a lake, ringed by snowy mountains (`rim_height`), and fractals coloured by their orbit traps |
| `infinite`, `stress-1600` | infinite repetition (arches with a bricks bump, glass orbs); 1,600 objects |

## The editor

Every panel is built from the same rows: a property's name on the left and its editor on the right. A number with a natural range (a level, a radius of effect, a count) has a slider, an open-ended one (a position, a size) a box you drag or type in, a switch a checkbox, one of a few choices buttons side by side. Hovering a name or an editor says what it does. Scene values (objects, materials, the environment) are undoable and saved with the file; render settings belong to the viewer.

- **Scene panel (left):**
  - **Environment** (at the top; it opens in a window of its own, as do Render > Lighting's *Environment…* and View > Environment…): the sun and sky (preset, day / stars / off, time of day, azimuth and elevation, sun and ambient levels, fog, cloud cover), Haze (its density and how high it reaches), World: gravity (Earth, Mars, the Moon or none), their colours, and the water's waves when there is water.
  - **Objects:** every object with its type, a bar and a figure for its share of the last frame's CPU time in aligned columns, as a tree: ▶ opens a group to its members and a boolean to its parts, nested as deep as they go (closed at first; selecting something, in the view too, opens what it is in). A modifier is listed under the shape it modifies, and a modifier of that modifier under it in turn (twist(bend(box)) shows box ▸ bend ▸ twist; a modified union lists its parts, then its modifiers); the shape's row carries the object's name, and its tick shows or hides the whole chain. Tick to show or hide an object, a group's member or a boolean's part; a group's members have their own cost bars, and hovering a shape's part gives its estimated share of the shape's cost. + Add and + Light are in the panel's title. From ten objects on there is a filter above the list: type part of a name, a type or a material's name and only those rows show, whatever was open, each under the object or group it belongs to (dimmed); Esc or ✕ clears it.
  - **Inspector:** every parameter of the selection, with defaults filled in and a description on hover. Under the selection's name, what it is: a long description (a flame's, a group's, an emitter's) as its first sentence, with *more…* for the rest (on hover, or opened by a click: that, and *less*, are kept as a preference). It shows the measured cost (share of the frame, milliseconds over all cores, evaluations) and per-node estimates from timing each operation of the distance program. Actions: duplicate, delete, frame, wrap in a combinator or modifier, add a child; friction, bounce, lock, shadow, step and bound.
- **Material library (M, or Library… in the material section):** every library material and every scene material rendered on a sphere (in the background, on three cores). A click gives one to the selection: a library material as a copy of its own, a scene material shared by name. A right click renames, describes or deletes a library material, describes a scene one, or copies it to the library. Find filters by name or description. The material section shows the current material on a sphere, updated as you edit.
- **Modifier library (K, or Modifiers… in the inspector):** twist, bend, round, bumps, ripples, waves, grooves, bricks, hexagons, scales, weave, cells, cracks, grid and shell, each shown on a sample block; a click wraps the selection in it (its settings then show in the inspector; Ctrl+Z takes it off).
- **Materials:** *Assign…* copies a library material (`library/materials.json`, 30 presets) into the node, so every assignment can be changed on its own; scene materials are shared by name (*Make unique* copies one). 🎲 *Random* generates a procedural material. The editor covers the pattern, two sets of colour, roughness, metal and emission that the pattern blends between, scale, warp, sharpness, bump, object or world space, and transmission. *Save to library* and *Share in scene* keep a result; the library is read from and saved to `library/materials.json` relative to the directory ray was started in (the built-in copy is used when there is none). The patterns are checker, grid, noise, marble, wood, cells, cracks, spots, stripes, bricks, hexagons, waves, ripples, scales, weave, windows and orbit, plus terrain and water; the pattern picker shows each on a sphere. A material's relief (`bump`) follows its colour pattern unless `bump_pattern` and `bump_scale` name another one (a plain colour with a bricks relief). Materials take a `description` (shown in the library).
- **Render panel (right):** statistics and every render setting in sections (Render, Lighting, Quality, Post, Camera). Render has what a moving view does ([smooth motion](#smooth-motion)): *fast while moving*, the frame rate to hold, the most resolution it may use, and direct light for a path-traced view in motion. Lighting holds the switches (shadows, AO, glowing objects, fog, haze strength, detail and contrast...); its *☀ Environment…* button opens the Environment. Post is what happens to the traced picture, without tracing it again: exposure, the tone map, saturation, contrast and warmth (the colour temperature), bloom, edge smoothing, the vignette. Camera shows the pose, copies it as a `--camera` argument, and has the lens ([depth of field](#depth-of-field)).
- **Load panel (bottom):**
  - CPU and GPU utilisation over the last minute, each split into ray and other processes (GPU per process through NVML);
  - render time per frame;
  - every core's load now;
  - video memory.
- **Cost heat map (H):** CPU time per pixel instead of the image, with a legend.
- **Help (F1, or the Help menu):** every shape with its parameters, defaults and meanings; materials and patterns; the mouse, and every command with its keys.
- **Commands:** one table (`src/ui/actions.rs`) names every command, its keys and its description; the menus show the keys beside each entry, the keyboard runs the same commands, and the help lists them, so they cannot disagree. Esc closes the help, the file window, Preferences, the Environment window or a library, else clears the selection (in game mode it goes back to editing). Revert (Ctrl+R) asks a second time when there are unsaved edits.
- **Editing:** undo and redo; save (Ctrl+S) writes the JSON back in its original key order, with the camera exactly where it is (its `camera` block: position, yaw, pitch, field of view, fly speed) and every render setting (its `render` block), so the file opens as it was left, in the viewer and in a headless render alike. Quick save (F5) keeps the same, unsaved edits included, in one slot, the quick save file (Preferences; `saves/quicksave.json`, relative to where ray was started, by default); quick load (F9) brings it back, after a restart too: keep the view where a problem shows, restart with the fix, F9. Edits made in a text editor reload by themselves while there are no unsaved edits here.
- **Unsaved edits are kept.** A scene with edits not yet saved is written once a minute, and as the window closes, to a file of its own beside the preferences (`~/.config/ray/recover/`; the scene's file is not touched), so a window closed without saving, a crash or a power cut loses a minute's work at most. The next time that scene is opened the status line says so and File > Recover unsaved edits puts the scene back as it was, with the edits, still unsaved (asked for twice over unsaved edits of now). Saving the scene removes the copy, Revert removes this run's (the edits were given up), and File > Discard the kept edits what an earlier one left. Another scene opened over unsaved edits, by hand or over the MCP, keeps them: they are offered when the first is opened again. A copy not written for thirty days is removed when the viewer starts. Preferences > *keep unsaved edits* turns it off.

Rendering runs on its own thread, so the panels stay smooth while a heavy scene renders.

### Depth of field

<img src="docs/images/depth-of-field.jpg" alt="The glass chess set through a lens: the pieces in the middle sharp, the near ones and the sea behind blurred" width="640">

Render > Camera > *depth of field* swaps the pinhole for a lens: what is nearer or farther than the distance in focus blurs. The value is the lens's radius as a share of that distance, so it means the same at any scale, a room or the inside of a fractal a millimetre across (0.01 is a portrait lens wide open at two metres, 0.03 makes a scene look like a miniature; the picture above is 0.015). *Autofocus* focuses on whatever is in the middle of the view; off, *focus* sets the distance in metres, and *focus on* sets it from the view: press it, then click what should be sharp (Esc gives the click up; on the sky nothing changes). In a scene file: `"render": { "aperture": 0.015, "focus": 0 }`.

Every pixel's first sample goes through the lens's middle and the rest through points spread over it, so the blur gathers with the samples while the view stands still, and a moving view (one sample a pixel) stays sharp and is not noisy. A scene that never settles (an emitter running, animated water) shows it once it is held still (Z), or with several *samples / frame*. The CPU and the GPU sample the lens alike. With no lens the picture is what it was.

### Smooth motion

A frame's time grows with its pixels, and a view on a 4K display has six million of them: traced whole, the showcase takes about 100 ms a frame there and the fractals 160 ms (10 and 6 frames a second). So while the camera, an object or a setting changes, the view is drawn at fewer pixels, and whole again when everything stops:

- **A frame rate to hold** (Render > *moving frame rate*). The moving view is drawn at as small a fraction of its resolution as it takes to hold the rate (down to a fifth each way; in a large view, where a fifth is still a quarter of a million pixels, on down to a tenth for a scene that would run at under half the rate at a fifth, and from there back up only as far as its frames fit), found from the frames' own times: down at once when frames run late, up again after a few with time to spare. A fraction that frames ran late at is not gone back to for half a second, then tried again by itself, and if they run late again, left alone for twice as long each time (up to four seconds): a frame's time is not always its pixels' (at one size the GPU took 25 ms instead of 4 every third frame, at the next size down never), and without this the resolution went up and down several times a second. The rate is the display's own by default: the desktop is asked what the display the window is on refreshes at (GNOME answers; elsewhere it is 60), so a 30 Hz display gets a sharper moving picture than a 60 Hz one, and neither is sent frames it would drop. Above 90 Hz it is half or a third of the display's. A number sets it by hand, *off* goes back to a fixed fraction (*moving resolution*, which is otherwise the most the moving view may have). In a scene file: `"motion_fps": "display"`, a number, or `"off"`. Frames count as late when they take, on average, more than the time allowed them (it was a tenth more, and a fraction whose frames took just that was kept: in a 4K view one frame in ten then missed its beat: with that one number put back, 2 runs of 10 of showcase with a key held fell to 53.8 and 55.7 pictures a second; with it, the lowest of 10 was 57.9).
- **A scene that moves by itself is a moving view.** An emitter's copies in flight (the showcase's fountain, whose drops fly through everything) are no edit and no falling body, and the view was drawn whole and anew for each of their steps, as fast as that came: in a 3840 x 2160 window 7.4 pictures a second (showcase takes 120 ms whole there, and the renderer ran flat out for them), in a 1700 x 1000 one 52, every other one late. Such a scene now counts as moving, as one with falling bodies always has: its frames go out on the beat, each drawn once, at as many pixels as fit a frame's time. The price is sharpness for as long as the scene moves, which for such a scene is until it is held still (Z, when it is whole and gathers samples), so it is not paid at any rate of exchange. A view the user moves holds the frame rate at whatever fraction of its resolution that takes, down to a fifth or a tenth, for as long as the movement lasts. A scene moving by itself in a view that would take under a third (0.34) of the resolution each way is drawn at two fifths instead, and its frames are given as many beats as one takes: every second frame of the display, every third, up to every sixth. (At the frame rate the bonsai, whose lake moves, stood at 642 x 391 of a 4K view for good.) Fewer beats come first; the time they leave then goes to the resolution, a step at a time while even the slower of the last few frames have room to spare, and back when two of them run late. Showcase with nothing held: 30.0 pictures a second at 1394 x 854 of 3214 x 1958 in the large window (a frame of 23 ms every other beat: two fifths and a step; at the frame rate it was 59.4 at 955 x 582), 30.0 at 1351 x 823 where the rate to hold is 30, and 59.7 at 812 x 661 of 1054 x 858 in the small one. The bonsai in the large window: 20 at 1285 x 783 (15 where the rate is 30), where it was whole at about 3; its frames take 35 to 45 ms from one to the next, and three beats leave no room for a step. The night scene: 30.0 at 1528 x 931. The beats follow the middle of the last few frames' times, so one slow frame changes nothing, and they go down only when a frame would fit fewer with room to spare; the camera's own fraction is left as it was meanwhile, and a view moved starts from it at once, a frame every beat. An emitter with nothing in flight leaves the view still. Water with its waves moving (or ripples spreading on it) is such a scene too. The island, whose sea moves, with nothing held: 59.6 pictures a second at 1473 x 897 in the 3840 x 2160 window where it was 20.5 whole (0.46 of the resolution each way, so the frame rate's own fraction, not the floor; 30.0 at 2272 x 1384 where the rate to hold is 30); in the 1700 x 1000 one 59.8 whole, as before, but a pass a frame (8 ms of the 16.7) where the renderer ran flat out to put one to three samples in each picture. And a path-traced sea is drawn in direct light while its waves move, as a path-traced view is while it moves: path traced it was one sample a frame, speckle that never cleared. Preferences > Performance > *smooth scene motion*, off, draws such a scene whole as before (the direct light stays).
- **Even frames.** The moving view's poses go to the renderer on a steady beat, one a frame at that rate, and each is drawn once: the renderer waits for the next instead of gathering samples for a view already left. The window does not wait for the display's refresh (a hidden window, or one in a headless session, would wait a second for every frame, and the control socket and a recording with it); it redraws when there is something new, about 170 times a second at most. A job that does not wait for its beat (a screenshot is waiting for it) starts the beat anew from then: counted as gone on the beat it did not wait for, the jobs of a screenshot taken while the view moved put the next beat seconds ahead, and the moving view stood still that long.
- **Starting to move.** A still view goes on gathering samples, a tenth to a fifth of a second a pass at 4K, and a pass cannot be taken back from the GPU. While someone is at the controls (there was input within the last two seconds), the GPU's part of each pass goes in chunks of about 25 ms and the CPU's jobs look whether to go on, so the pass gives way to a view that starts to move: the first moving image comes about 35 ms after the first move, instead of up to a whole pass later. Left alone, passes are traced whole: the chunks cost from nothing to about a tenth of a pass's time (each ends when its slowest pixels do, with the rest of the GPU idle by then).
- **A first picture at once.** Of a scene just opened nothing is known of what a frame takes, and its first picture used to be drawn whole: at 4K, 0.2 to 0.7 s on the CPU alone (the GPU's shader was built meanwhile), with nothing to see until then. Three things changed. The first frame of a scene is drawn with 600,000 pixels at most (a view of up to 740,000 pixels whole, a 4K view at 0.3 of its resolution each way), and what it takes says the fraction to go on at if the view moves; the view whole follows. The render device is made while the window is, not once the window is up. And it takes up the scene the viewer opens with as soon as it is made (unless the scene is set to the CPU alone), so the GPU has its part in the first pass. In a 3214 x 1958 view the first picture shows 731 ms after the viewer starts (showcase), 714 (cornell) and 807 (bonsai), where it took 1338, 949 and 1632, and the first picture of the view whole after about 1020, 914 and 1240 ms (before, the first picture was the view whole; and showcase's was measured before its fountain made its view a moving one: the view whole now comes when the scene is held still); in a 1600 x 900 window, showcase's after 735 ms where it took 878. These are medians of three and five runs in a private headless session, on a machine with other work; the window itself takes about 700 ms of each. The scene itself is compiled while the window is made too, which a scene slow to compile gains by (flames, half a second of fractal flames: its first picture after 800 to 836 ms where it took 938 to 957; one that reads but does not compile now says so as the window comes up). Whether NVIDIA's encoder works is asked once the viewer has been up a moment with the view still (asked as the viewer started, it cost the first frame 50 ms; asked two seconds in, a moving view a frame or two).
- **A moving view takes four bounces at most** (Render > *moving: bounces*; 0 for as many as *bounces*). Deep glass is most of a moving frame's time: the bonsai's 8 bounces take 19.6 ms a frame at 642 x 391 where 4 take 12.9, and what the later bounces add (0.9 of 255 a pixel on average) hardly shows while the view moves. With four, the bonsai moves at 57 pictures a second in a 3214 x 1958 view instead of 51 (each picture on the window a frame sooner), and glass, set to 6, at 955 x 582 instead of 803 x 489. All of them again as soon as everything stops; a scene of four bounces or fewer moves as before. A scene that never stops (an emitter, bodies that never come to rest) is drawn with the limit for as long, so one set to more bounces wants *moving: bounces* 0 (none of the shipped scenes that keep moving is); and a recording of the window (F10) shows what the window shows, limited bounces too, where one rendered a frame at a time has them all.
- **A path-traced view moves in direct light** (Render > *moving: direct light*, on by default). One path-traced sample a pixel, which is all a moving frame has, is speckle; direct light is clean, and quicker. So while a path-traced view or its scene changes it is drawn with direct light only, and path traced again as soon as everything stops (darker where the light is all indirect, the same picture otherwise). A scene that changes by itself counts too, at its full resolution (a fountain's drops start the image anew every time): Z holds it still, and it is path traced. A picture asked for over the MCP is always as the mode says, and so are a recording's steady frames. In a scene file: `"render": { "motion_direct": false }` path traces while moving too.
- **A still view leaves room.** While it gathers samples, the renderer rests after each pass, a tenth of the time by default (Preferences > Performance > *busy while still*), so that a long accumulation does not hold the GPU the whole time and the rest of the desktop stays smooth; a view that starts to move ends the rest.
- **No waiting on memory.** The still view and the moving view each keep their frame, so going from one to the other allocates nothing, a still view come back to unchanged goes on from the samples it had, and the moving view's frame changes size in place.

The right end of the menu bar says which it is doing: `60 fps · 1140 × 739 of 2959 × 1918` while the view moves, the samples gathered (with a bar) while it stands. Stats has the moving view's size too.

Measured in the headless test session (60 frames a second there; `tools/gui-test.sh` with `RAY_PACE`, below) at a 3800 x 2060 window, its view 3155 x 1918, turning for five seconds past the scene and the sky; the machine had other work too (a load average of 5 to 25 on 24 threads):

| scene | frame rate off: every moving frame whole | frame rate held (60) | at about |
| --- | --- | --- | --- |
| `showcase` | 23 images a second; 1 in 20 came after more than 104 ms | 55 a second; 1 in 20 after more than 33 ms | 2045 x 1243 |
| `fractals` | 18 a second; 1 in 20 after more than 197 ms | 54 a second; 1 in 20 after more than 33 ms | 1875 x 1140 |
| `night-city` | 23 a second; 1 in 20 after more than 79 ms | 57 a second; 1 in 20 after more than 17 ms | 1875 x 1140 |

The size follows what is in view (sky is cheap, a fractal filling the view is not: with the fractals alone in view it goes down to about 680 x 440). A whole frame of these scenes at that size, the scene filling the view, takes 97, 162 and 57 ms (`--bench`), as before.

How soon the first moving image comes after the view begins to move, from a still view gathering samples, six starts each:

| scene | as input comes | frame rate off, nobody at the controls (whole passes) |
| --- | --- | --- |
| `showcase` | 44 ms, 100 at worst | 91 ms, 235 at worst |
| `fractals` | 33 ms, 50 at worst | 76 ms, 381 at worst |
| `night-city` | 33 ms, 44 at worst | 116 ms, 165 at worst |

(33 ms is two frames of the test session: the pose goes out on one and its image is shown on the next but one. The worst of the first column is the first start, a key pressed after six seconds without input: the pass in hand was a whole one.)

## Controls

| input | action |
| --- | --- |
| left click | select the object, and the node of its tree, under the cursor |
| drag a handle of the selection | **Move** (x / y / z arrows): slide it along that axis, Ctrl on a 10 cm grid. **Rotate** (rings): turn it freely like a trackball; Shift turns it only about the grabbed ring's axis, Ctrl about that axis in steps of 15 degrees. **Scale** (cube-ended handles, along the object's own axes): resize it evenly; Shift stretches it only along the grabbed axis (box sizes, ellipsoid radii, a cloud's `stretch`, cylinder and cone height or radius, a NURBS surface's control points; a sphere becomes an ellipsoid; other shapes, such as unions and fractals, scale evenly). The tool bar in the view's corner, or T, picks the tool. An object placed with the handles stays put, in water too, until it is dropped |
| left drag on an object | carry it; let go to drop it: it falls, collides and settles with rigid-body physics (per-object mass, friction and bounce), knocking into whatever it hits |
| while carrying: ↑ / ↓ (or the wheel) | farther / nearer |
| while carrying: ← / → | tip it forward / turn it clockwise as seen from the camera (Shift: the other way) |
| while carrying: hold right button | charge a throw (full after 1.2 s, shown by a ring at the pointer); let go to throw along the view: up to 300 m/s for 5 kg or less, heavier objects slower |
| left drag elsewhere (or middle drag) | look around |
| Alt + left drag | orbit: the view turns about the point under the cursor as the drag began (marked while it turns), which stays where it is in the view; with nothing there, about a point ahead |
| right drag | pan: the grabbed point follows the cursor |
| mouse wheel | move toward or away from the point under the cursor: each notch takes 15% off the distance (or puts it back), finer the nearer, never through it, eased over a fifth of a second (Preferences > Mouse > *smooth wheel*; off, each notch is taken at once) |
| Shift + mouse wheel | a plain step forward or back (0.3 x the fly speed a notch), through walls |
| W A S D, R / F (Space / C) | fly; up / down. Flying slows toward whatever is ahead (at most 3 times its distance a second) and stops short of it, so a fractal's crevices can be explored |
| L | headlight: a light at the camera, for the inside of objects and a fractal's crevices (strength, reach and shadows in Render > Lighting; with shadows it hangs a thirtieth of its reach above the camera, so they show, or halfway to the nearest surface when that is closer) |
| M, K | the material library, the modifier library |
| Shift, Alt, [ ] | faster, slower, fly speed |
| Q / E, arrows | turn left / right; arrows also up and down (when not carrying) |
| . | frame the selection: the camera goes to where it fits the view; with nothing selected, everything in the scene but the ground (a plane, a terrain, water) |
| Del, Ctrl+D | delete, duplicate |
| Ctrl+C, Ctrl+X, Ctrl+V | copy, cut, paste: the selected object (or part) goes to the clipboard as its JSON, and pastes into this scene or another as a new object (a copy pasted where its original stands goes a little aside). It is text: an object's JSON from a file, a message or an assistant pastes the same way, a list of them all at once, and one that does not compile is refused with the reason |
| Ctrl+Z, Ctrl+Shift+Z / Ctrl+Y | undo, redo |
| Ctrl+S, Ctrl+Shift+S, Ctrl+O | save, save as, open (File > Open recent has the last dozen scenes opened or saved; the open file's folder is listed, `saves/` by default, with each scene's description; *saves/*, *screenshots/* and *↑* go to other folders); saving stores the camera and every render setting |
| F5, F9 | quick save, quick load: the scene, the camera and every setting in one slot (the quick save file in Preferences; `saves/quicksave.json` by default) |
| T | handle tool: move, rotate, scale |
| 1-7 | modes: direct, path traced, normals, albedo, depth, search steps (a count of each camera ray's search steps, not time: the cost heat map, H, shows time), object cost (each object coloured by what one evaluation of its shape costs, with a ranked list of the kinds in the scene) |
| H | cost heat map |
| G | device: GPU + CPU, GPU only, CPU only |
| Ctrl+R | revert: load the file again (with unsaved edits, press twice) |
| Esc | close the help, the file window, Preferences, the Environment window or a library, else clear the selection; in game mode, back to editing |
| Ctrl+, | preferences: where recordings, screenshots and the quick save go, microphone, mouse look, interface size, CPU share |
| P or F12 | screenshot to the screenshots folder (Preferences; `~/Pictures/ray` by default): the 3D view, rendered whole at full quality first (see Screenshots), or the whole window as it is with File > Screenshots include the interface. The picture carries the moment |
| F10 | record a video of the window to `~/Videos` (again to stop; the folder is in the preferences): the interface, the pointer, game mode; with the system's default microphone when File > Record the microphone is on (the default). The title bar shows the time while it records |
| Z | hold the scene still, or let it go on (Edit > Pause, the ⏸ button): emitters, falling and floating objects and the waves stop where they are; the camera and game mode's walker stay free (the camera's glides too: a view gone to, once around, a click on the axes, the MCP's `glide_camera` and `hold_keys` keep their own time). A scene that never settles (a fountain running, a sea moving) then gathers its samples: smooth edges, a path-traced picture without grain, depth of field |
| Ctrl + arrows, Ctrl + Page Up / Down | nudge the selected object 10 cm (with Shift: 1 cm): left / right and away / toward along the world's axis nearest that way in the view, up and down. It stays where it is put, as after a handle's drag; a locked object says so |
| Home | the view the scene was opened or last saved with |
| the axes (the view's top right corner; View > Axes) | which way x, y and z point as the camera looks, the far ends dimmer. A click on an end looks from that side: the camera goes round the selection (or, with none, what is in the middle of the view) to look at it from +x, from above (+y), and so on, as far from it as it was |
| View > Go once around | a turntable: the camera goes once round the selection (or, with nothing selected, what is in the middle of the view) in eight seconds at an even pace, looking at it throughout. A fly key or a drag in the view takes the camera back. File > *Record once around* records it in one go: a steady recording of exactly the turn (eight seconds at the video's frame rate, at the preferences' size and samples a frame), which ends by itself and loops without a seam |
| Ctrl+Shift+1 to 9, Ctrl+1 to 9 | save the view as one of the scene's views (over that number's, or as the next), and glide back to it: where the camera is, the way it looks, its field of view. View > Views lists them, saves and removes, and with two or more *Fly through them* takes the camera from where it is through every view in turn in one smooth curve, three seconds a view (a fly-through; recorded, a video of the tour). They are in the scene (its `views`), so saving the scene keeps them, and a headless render takes one with `--view`. In game mode the walker turns the way the view looks and stays where it stands |
| O | get out: from inside an object (the view goes black) to the nearest place with room around the camera, a tenth of a second's flying at the fly speed (View > Get out) |
| Tab (Esc back) | game mode: walk around inside the scene, first person, interface hidden (see below) |
| Shift+Tab | hide or show the panels |
| F1 | help |

## Game mode

Tab (or the ▶ Game mode button beside Drop all) turns the viewer into a first-person walker and back; the camera stays exactly where it is both ways. The viewer takes Tab and Shift+Tab before egui sees them (egui moves the keyboard focus with Tab, and took it), except while a text field is being typed in. The interface goes, the pointer is held, and:

| key | |
| --- | --- |
| mouse | look |
| W A S D, Shift | walk, run: hold Shift, or tap it while moving and you run on until you stop (in the air WASD steers a little) |
| Space | jump: a person's push, a metre on Earth, higher where gravity is weaker; with W, A, S or D held, a leap that way (about 4 m walking, 8 m running) |
| left mouse button | gravity gun: hold to charge (a ring round the crosshair fills over 1.5 s), let go to fire: whatever is under the crosshair within 30 m (more for a bigger walker) is sent off along the look, harder the longer it was held (a tap nudges; full charge: 40 m/s for 20 kg or less, heavier things slower), spun when hit off centre. The crosshair turns orange over something it can move; locked objects stay put; Ctrl+Z back in editing undoes a shot |
| right mouse button | rocket pack: hold to fire. It builds up over two seconds (the gauge, bottom right, fills; its tick is where it lifts you) and dies away when let go; at full power it pushes twice Earth's gravity. It is on your back, so it leans with the look: looking down tips the push forward, looking up back, never more than 40 degrees (past that you would tip over) |
| middle mouse button | a new floor: whatever the crosshair is on (a wall, a ceiling, the far side of a fractal's tunnel) becomes the ground. Your down turns smoothly toward its surface, the view still looking where it did, as you fall to the point you aimed at (an arc under the scene's gravity, a lob if it is far across); from then on that surface is the floor to walk on, and walls and ceilings are walls and ceilings to it. The keys or the rocket take over mid-fall; aim at the old ground to go back |
| R / F | grow / shrink, feet where they are (Shift: faster); it grows only where it fits |
| in water | on a bottom you walk, however deep (slower the deeper); with nothing under you, you float chest deep with your eyes out, riding the waves: W A S D swim, Space kicks up, Space while looking down dives; under water you swim where you look (Space swims up), neither sinking nor rising, until your head comes out; swimming into a ledge up to a little over your height climbs out onto it. Looking down into deep water shows the water's own colour |
| O | get out of what you are stuck in (inside a fractal, where the walker cannot push itself out): to the nearest place your body fits, as tall as you are |
| L, P, F5 / F9, F10 | headlight, screenshot, quick save / load, record a video |
| Tab or Esc | back to editing |

The walker starts with its eye at the camera: a person's height, or standing on what is below when that is nearer, smaller still where the space around is tight (so in a fractal's tunnel it comes out micrometres tall). Started inside a fractal (whose inside gives no way out), it is as small as it gets (10 nm) and stuck; O gets it out. Its body is three spheres stacked into a capsule (`src/ui/game.rs`), pushed out of whatever it overlaps along the scene's distance, in steps of at most half a sphere's radius so it never passes through a wall or a floor; it slides along walls, hops onto ledges up to a third of its height, and stands still on a floor without creeping. It collides with the scene as the frame draws it: the fractals at the frame's detail and anchored at the camera (`render::view_query`), so the tunnels it walks into are the ones on the screen. Gravity is the scene's (Environment > World: Earth by default, Mars, the Moon or none), pulling down whichever way the middle button made down: the walker then lives in a frame of its own, turned from the world's, and the probe turns what it asks about into the world (water stays the world's: a walker on a wall does not swim); the jump and the rocket are a person's on Earth, so they carry further where it is weaker. Speed, gravity and the rocket's thrust scale with the walker's height, so a hop or a fall takes as long at any size; in the air it slows a little (drag), so leaning on the rocket gives a top speed. It can be 10 nm to 10 km tall. Its feet and the camera are kept in f64 (`Camera::fine` holds what f32 cannot of the camera's position; saves keep it), so it walks smoothly a micrometre tall six metres from the origin.

Not yet: it does not push objects, and there is no sound. Below a few micrometres only the Menger sponge and slices stay sharp; Sierpinski, the kaleidoscopic IFS and analytic shapes are f32 in world coordinates (planes and boxes resolve to about a micrometre).

## Preferences

File > Preferences (Ctrl+,) holds what goes for every scene, saved as it changes in `~/.config/ray/config.json` (`$XDG_CONFIG_HOME`); a scene's render settings stay in the Render panel and the scene. Recording: the videos folder (the desktop's Videos folder, `~/Videos`, by default), the microphone, frame rate and quality. Files: the screenshots folder (`ray` in the desktop's Pictures folder, `~/Pictures/ray`, by default) whether screenshots include the interface, and their size and samples (rendered whole: the view's size and 256 samples a pixel by default), the quick save file (`saves/quicksave.json`), reloading a scene changed on disk. Mouse: look speed and inverted up and down (looking around and game mode), and whether the wheel's steps are eased. Interface: its size. Performance: the share of the CPU's cores the renderer uses (from the next start), the share of the time a still view may keep the GPU and the CPU busy while it gathers samples (90% each by default: the rest keeps the desktop smooth), whether a fractal flame shows as a quick draft while it is dragged, and whether a scene that moves by itself (an emitter's copies in flight, water moving) is drawn as a moving view (*smooth scene motion*; both on). `~` is the home folder; a relative path is from ray's folder. Back to the defaults is a button.

## Screenshots

A screenshot (P or F12) of the view is rendered whole before it is saved, the way a steady recording's frames are: the scene's clock holds still while the view, at the screenshot size (Preferences: the view's at full resolution unless set, up to 3840 x 2160), gathers the screenshot samples (Preferences: 256 a pixel by default; 0 waits until the image converges), with the count on screen, and then it is written. A noisy path-traced view comes out clean. While a video records, a screenshot is the image as it is. It is a PNG with the moment it shows inside it, in two compressed text chunks ahead of the pixels. `ray-scene` is the scene as a quick save keeps it: the unsaved edits, the materials, the camera exactly (f64, so a millimeter-sized walker's view comes back), and every render setting, including the headlight. It is a scene document as it stands. `ray-still` is the rest: the scene file it was taken of, when, the image's size, the object count and, in game mode, the walker's feet and height. A plain `Description` chunk says where it was taken from, for picture viewers and `exiftool`.

Open a screenshot like a scene, with File > Open (the Open window lists screenshots among the scenes, and its *screenshots/* button goes to their folder), `ray shot.png`, `ray shot.png --out render.png` or MCP `open_scene`, and the moment comes back. The scene file it was taken of is the one being edited, so saving writes there and never into the picture. That file shows unsaved edits only if the screenshot's scene differs from it, the view aside. A screenshot taken in game mode puts the walker back exactly as it stood, at its height (entering game mode anew would guess the height from the ground). What the physics moved is in the scene; an emitter's copies are not, and start again. The idea: find a place interactively, take a screenshot, and a script (or Claude over MCP) starts a video from there. `tools/demo/still.py` prints a screenshot's moment and camera, and can write out its scene.

## Recording

F10 (File > Record video) records the window, everything it shows, to `~/Videos/ray-<date>.mp4` (the folder is in the preferences); F10 again stops it and the file is finished in the background (a message says when). Each frame the window draws is captured (egui's screenshot of it) and handed to ffmpeg on a thread, with the pointer drawn in where it is (the desktop draws its pointer above the window, so a capture has none; hidden while looking around and in game mode). ffmpeg encodes with NVIDIA's encoder when it has it (else x264) at 30 frames a second (the preferences set the rate and quality), and with File > Record the microphone on, takes in the system's default microphone (PulseAudio / PipeWire) for narration. Picture and sound are both stamped by the wall clock as they arrive, so they stay together whatever the frame rate (a slow frame is simply shown longer). The title bar shows the time and the file while it records; it is outside the window, so not in the video. When the file is finished, the menu bar (in game mode, the view's corner) says where it is for 20 seconds, with buttons to play it and open its folder; File > Play the last recording and File > Open the videos folder do the same later. It needs `ffmpeg` installed; what went wrong, if anything, is in a `.log` beside the video.

A **steady** recording (Preferences > Recording > steady) is for a scene that draws slower than the video plays (it keeps the GPU and the CPU nine tenths busy at most, resting after each pass, as every frame rendered whole does: the desktop stays usable through a long one): every frame of the video is the view drawn whole, and the scene (the walker, the physics, the waves, held keys, the camera's glides) moves on exactly 1/fps between one frame and the next, however long a frame takes. A fractal drawn at a frame a second plays back smoothly at 30, recorded thirty times slower than it plays. It records the view as rendered, at a size of its own (`size`, 1920 x 1080 by default, whatever the window's; or the view's at full resolution), not the window (no panels, crosshair, pointer or selection outline; a busy GPU can keep a window from drawing more than about a frame a second while the renderer's own work still gets through). Each frame waits for its samples a pixel (`samples a frame`, 16 by default, which smooths the edges; a path-traced scene wants hundreds; 0 waits until the frame converges), is encoded by x264 (slow preset), and there is no sound. The window shows the frames as they are drawn, whole: a frame as it gathers its samples twice a second, then the finished one. It redraws for nothing else meanwhile (the scene holds still between frames): the window draws on the GPU the render is using, and redrawn at its frame rate it made a video's frames take 13-21% longer (1920 x 1080, 16 samples: showcase 1.07 → 0.82 s a frame, glass 1.20 → 1.07, fractals 1.58 → 1.31; measured in the tests' private session, not on a desktop with a compositor of its own at work).

Over MCP, `render_video` makes one with its own size, frame rate, samples and quality (x264's crf, 16 by default) that ends by itself after so many seconds of video, exactly that many frames, and keeps the GPU and the CPU busy at most `max_load` of the time (0.9 by default: after each pass the renderer rests a ninth as long, so the computer stays usable through a long recording); `viewer_status` shows how far it is (frames, seconds a frame, time to go) and names the file once it is whole (`last_video`). Driven from outside (`hold_keys`, `glide_camera`), it makes scripted videos: `tools/demo/` records the demo this way (`session.sh` starts a private headless viewer, `make_demo.py` records each segment at 1920 x 1080, `assemble.py` captions and joins them). A 1080p frame of a fractal at 16 samples takes about 3 seconds; the Cornell box at 1024 samples, about 12.

## Physics

Every object that is not locked can move. Planes, terrain, water and unbounded shapes are always locked. A moving object is a rigid body made of about 300 points sampled evenly on its own distance surface (closer together where that leaves too few, as on a long row of columns), plus points on every downward-facing surface from a grid of rays shot up from below, so whatever it stands on supports it:
- **Against the fixed scene,** its points query the scene's distance field, leaving out every moving body. Everything solid collides, glass and lamps too (AO's query leaves out what casts no shadow; physics' leaves out only the water plane, which floats things instead). No meshes anywhere.
- **Between two moving bodies,** each one's points are evaluated in the other's own distance program (or NURBS surface) at its exact current pose.
- **Waking:** a resting object that takes a real impact (more than 0.2 m/s at the contact) joins the simulation, so a thrown ball knocks down a stack or a row of dominoes. A body that has been still for half a second goes back to rest in the scene.
- **Contacts:** the touching points of each surface merge into up to four spread over the patch (the deepest, the farthest from it, and the farthest on either side of the line between them), so a standing domino or column is held at its corners rather than balanced on one point. Sequential impulses resolve them, weighted by the two masses, with Coulomb friction (the geometric mean of the two `friction` values), restitution for real impacts (`bounce`), friction against spinning in place, rolling resistance and positional correction.
- **Mass:** `mass` in kg, or automatic from the size (300 kg per cubic metre of the bounding box, half filled).
- **Carrying:** a carried object is infinitely heavy: it shoves what it touches.
- **Gravity:** `gravity: false` makes an object float where it is let go; a knock moves it only a little way (lights are made like this).
- **Fast objects** take smaller steps (none moves more than 30% of its radius per step, down to 1/7680 s), so a 300 m/s throw does not pass through a wall.
- **Hard hits** (over 1 m/s) also wake what the struck object rests against, within the same step, so a stack takes the blow as a whole rather than as a wall.
- **Water:**
  - It does not collide.
  - Buoyancy: each body is filled with up to 1000 points on a grid (the inside of its distance field). Each point under the surface is pushed by the weight of the water it displaces, at that point and along the surface's normal there. The surface is the rendered one, waves and ripples included, so a body lighter than water floats at its own depth, rights itself, bobs, and rides, rocks and drifts on moving waves; a heavier one sinks to the bed.
  - Mass: a material's `density` times the body's volume (ice 917 floats with 8% above the surface; stone 2600 sinks), unless the object has a `mass` of its own; without either, about 150-300 kg per cubic metre from its size, so it floats.
  - The water moved along with a body (added mass, half the water displaced) limits how fast buoyancy can speed it up, quadratic drag over the wetted cross-section slows it, and while it lies in the surface its bobbing is damped to settle in a few rises. A beach ball let go a metre down rises at about 4 m/s and leaps out of the water; sinkers fall at a few metres per second.
  - While the waves are animated, floating objects wake by themselves and stay awake. Changing an object's physics settings (friction, bounce, mass, gravity, lock, material density) sets it moving at once.
  - Anything moving through the surface sets off ripples (a carried object too): rings that spread at 0.9 m/s and fade within a few seconds, at most 32 at once. Each one bends the reflections and refraction and focuses the light on the bed.

`--drop N[,H]` (headless) drops object N from H metres and prints where it settles, and how many ripples it made. `RAY_DROP_VEL=x,y,z` throws it instead.

## GPU

`src/gpu/lib.wgsl` is the CPU renderer ported per pixel: the same distance functions and fractals, BVH traversal, terrain march, water, materials and patterns, lights and emitters, the Direct and path-traced integrators and the debug views. `src/gpu/codegen.rs` turns each object's distance program into a WGSL function. Programs with the same structure share one function and read their numbers from the scene buffer, so editing a value or dragging an object never rebuilds the shader; only a new kind of shape tree does. A build the driver has not seen takes several seconds (2.5 s for one small structure, 6 to 9 s for a full gallery on an RTX 5080), milliseconds once it has cached it (`~/.cache/nvidia`); a new build of ray changes the shader, so its first open builds afresh. The viewer builds on a thread and renders on the CPU meanwhile, so a scene shows in under a second and the GPU joins when its shader is ready (the Render panel says which); headless renders wait for it. Besides the general kernel, which draws every mode, the viewer builds one for the current mode and lighting flags, without the code they turn off, and switches to it when it is ready; a headless render builds only that one. The kernels of the last eight sets of shape structures are kept beside the ones in use, so a scene that goes back and forth between sets builds each once (an emitter's objects growing in, an edit undone and redone, an object hidden and shown), and a build still running when the scene moves on is finished and kept. water's ducks go round three sets about three times a second, and at every change the GPU sat out a pass or two while its kernels were built again (23 of 600 passes at a 4K window, 56 pictures a second; now 2 of 600, 59; `shader_builds` in the viewer's status counts the kernels begun). `RAY_GENERAL_KERNEL=1` keeps the general kernel, to compare the two. The viewer logs its startup to stderr: when the window, the render device, the first frame and the GPU's shader were ready.

**Sharing a frame.**
- The frame is cut into 16-row bands, dealt out as the pass is traced. The GPU takes its share first, in one chunk (a chunk cannot be taken back, and another costs it a millisecond or two): a run of the dealing order, which counts with the bits reversed so that any run of it is spread over the whole picture. The CPU takes the others one at a time from the other end, the costliest it knows of first, and if the GPU is done while bands are left it takes more of them, as many as end the pass soonest. Each device keeps at least a band of every pass, so that both stay timed, except where the CPU's one band would be done later than the GPU with all of them (a scene the CPU traces far slower, drawn small: NURBS in booleans, a moving view): then the CPU sits out, and is timed again after 120 passes, twice as many each time it is found as slow, or at once when another scene is open or the GPU's pace is half or double what it was.
- So neither waits while there is work to take, whatever each band turns out to cost. With the share fixed before the pass (as it was), the device that finished first waited: a third of the pass in showcase, whose rows differ twentyfold in cost, so that a comb of every fourth band took the CPU 18 ms or 80 by where it fell and the share never settled. Both devices, 1920 x 1080, a sample a pass (medians, the machine busy with other work): showcase 35.8 → 23.7 ms, bonsai 105 → 93, materials 30.2 → 28.8, fractals 66.9 → 65.2, glass and landscape the same, island 12.1 → 12.3. A video's frames of showcase: 0.81 → 0.57 s.
- Afterwards the CPU adds the GPU's samples into the accumulation and runs the post pass (bloom, edge AA, tone mapping). Adding them is memory traffic and little else (8 bytes read and 28 written a pixel, into planes far larger than the cache once the view is; one thread is nearly as quick at it as all of them), and at a 4K window it was 2 to 3 ms of a moving view's 11. Where the GPU has 1.2 megapixels or more, its rows are now written past the cache, eight pixels at a time, which spares reading every line that is written over: a megapixel of them takes 0.69 to 0.77 ms where it took 0.93 to 1.14 (island, playground and cornell moving in a 3840 x 2160 window). That is 0.3 to 1.4 ms of a pass at those sizes; the sizes the moving views hold are the same, within the step they vary by from run to run. Smaller, the planes are in the cache, where the post pass reads them, and writing past it was slower. And a moving view's pass, which is drawn once as a rule, does not write the sums of the GPU's rows at all, only their means: 0.46 to 0.62 ms a megapixel where the sums took it to 0.69 to 0.82 (0.4 to 0.6 ms of a pass at those sizes; the sizes held are the same, within the step they vary by from run to run). A pass that adds to such a frame after all (the view standing still where it stopped) first makes the sums from the means, which for the one sample of a moving pass is exact.
- The share planned for the GPU is steered each frame so that both finish together: the GPU its share, the CPU all the rest. It is steered on finish times rather than rows per millisecond, because the GPU has a fixed cost per frame (submit, copy back). That cost would make rates undervalue it on small frames. Each side always keeps at least one band, so both stay measured.
- The CPU works in jobs of two rows of a 16x16 tile, and its threads take them from the band in hand a few at a time: one at a time from a band that was costly the last time, a tile's worth from a cheap one. A single costly tile, such as the Mandelbulb seen through the glass ball, takes 10 ms on one thread, so it is spread over several threads instead of holding up the frame; and a band with such tiles is taken first, so that they are traced beside the rest instead of after it. This also made the CPU alone faster where the rows differ (showcase 136 → 112 ms; even scenes the same).

**Its own device.** The renderer has its own wgpu device rather than the window's. Work on one queue runs in order, so a shared queue would hold every traced frame behind the window's wait for the display. Both devices ask wgpu for its small memory blocks (`MemoryHints::MemoryUsage`): by default it takes host-visible memory in 128 MB blocks and pins them, which made the viewer's resident memory about 820 MB instead of about 350 MB, for no measurable speed.

**Device setting.**
- Render panel buttons: GPU + CPU (the default), GPU only, CPU only. The G key cycles through them; `--device both|gpu|cpu` sets it headless.
- The cost heat map always uses the CPU, since it measures CPU cycles. The per-object cost bars are measured on the CPU's rows.
- Agreement with the CPU, as mean difference per channel out of 255:
  - Direct mode: 0.04-0.21;
  - debug views: 0.07 or less;
  - path tracing: the difference is noise only.

## Headless

```
target/release/ray SCENE.json --out shot.png [--size 1280x720] [--frames N] [--spp N]
    [--mode direct|path_trace|normals|albedo|depth|steps|cost] [--bounces N]
    [--camera x,y,z,yaw,pitch] [--view N|NAME] [--set '{"ao": false}'] [--bench] [--device both|gpu|cpu]
```

`ray raycast SCENE.json` casts rays through a scene without a window, for tools: each line `ox oy oz dx dy dz` on stdin gets a line on stdout, `t nx ny nz` (the distance to what the ray hits and its normal) or `miss`. Each ray is seen from its own origin, at the detail a 1920 x 1080 view from there would draw; the demo's planners (`tools/demo/interiors.py`, `catalog_walks.py`) find their walks through the fractals with thousands of them.

This renders `N` frames (accumulating), writes the PNG and prints the median frame time. `--bench` prints every frame: how the rows were shared, the GPU's and the CPU's time, and post. Per-object profiling is on. `--drop N[,H]` first drops object N with the physics.

`tools/gui-test.sh [scene] [out.png] [frames]` runs the viewer inside a private headless GNOME Shell (its own D-Bus session, with settings in memory) and saves a capture of the whole window, panels included. That tests the GUI without opening anything on the desktop. `RAY_TEST_SELECT=n`, `RAY_TEST_HELP=1` and `RAY_TEST_HEAT=1` preset the selection, the help screen and the heat map; `RAY_TEST_DROP=n` drops object n at start; `RAY_TEST_SCREENSHOT=n` presses P at frame n; the script's header lists every hook (game mode, held keys, Tab, recording, the windows...).

Frames in these tests are a 60 Hz display's (the viewer keeps to that pace under test), so a frame count is a time. `RAY_PACE=from-to` times the frames from..to and logs how evenly the window's frames and the renderer's images came, how long a view waited from being posted to being shown, how soon the first moving image came after the view began to move, and where the window's own time went (`src/ui/pace.rs`); with `RAY_TEST_HOLD=e:60-360` that is a view turning. `RAY_TEST_WINDOW=WxH` sets the window's size (give `RAY_TEST_MONITOR` room for it), `RAY_TEST_ALERT=1` or `0` has a still view's passes always or never give way in chunks, `RAY_PRESENT=vsync` has the window wait for the display, and `RAY_BIN=path` runs another build of the viewer, to compare two. The graphics driver keeps compiled shaders by the program's name: a copy under another name builds its shaders anew the first time, for up to ten seconds a scene, so run it once before timing it.

`tools/test-all.sh` runs every check below in turn, a line each, and fails if any does, in about a minute and a half (`--quick` leaves out the interface's). Nothing writes to `saves/` or the home folders: the scripts give the viewer preferences of its own in a temporary folder.

- `cargo clippy --release --all-targets -- -D warnings`: the linter, any finding a failure (two style lints are off for the whole program, with the reasons, at the top of `src/main.rs`).
- `cargo test --release`: 140 unit tests (and 4 ignored helpers), a few seconds once the GPU's shaders are cached. A pass in chunks drawing what a whole one does, on either device; a pass of several samples on the GPU (a dispatch each, summed there) adding up to what passes of one do and to the CPU's picture; the bands dealt once each and evenly, and both devices sharing a pass (every band traced once, whole or in chunks, the picture the CPU's); which passes give way to a newer view; a still view keeping its samples while the view moves; the moving view's resolution settling under its frame rate; the displays' rates read from the desktop's answer. The NURBS math and its distance grid; the anchored sponge's precision; compiling groups, NURBS in booleans and modifiers, and every shape; surfaces built once across recompiles, and only the objects that changed read from their JSON again; every scene in `saves/` loading whole; the GPU's code (programs of one shape share a function; NURBS leaves bring the NURBS code) and its scene buffer (the surfaces uploaded once each, and left where they are by an edit, which draws what a fresh upload does; a flame that changes written into the terrain buffer alone, where there is room, drawing what a fresh upload does); the renderer going idle when nothing changes; the camera orbiting a point that stays put in its view; the lens's samples, and a lens blurring what is out of focus and nothing else; the picture's colour settings doing what they say without starting the image anew; with a GPU, the GPU drawing what the CPU does in small scenes (shapes, NURBS alone and in glass, NURBS in booleans and twisted, terrain, under water, a fractal, two fractal flames, haze with light shafts and a lamp; RAY_GPU_CASES=name,name compares only those); physics (a box comes to rest on the floor, the scene's gravity, floating and sinking by density, throws and the gravity gun's speeds and spin); the game-mode walker (walking, jumping, the rocket, growing, ledges, tunnels, floating, swimming, diving, wading, climbing out, shrinking in flight, getting out of the Mandelbulb it is stuck in, at its height or at 10 nm); the camera getting out (of a block through its nearest face, of the Mandelbulb); recording (frames cropped and padded, the pointer drawn, a real recording through ffmpeg with both encoders, file names); preferences (saved and read back, a bad file kept aside, the desktop's folders); screenshot names; screenshots carrying their scene (a megabyte of it back exactly, ahead of the pixels, listed in the Open window); the object list's tree (modifiers under what they modify, every node of every saved scene on one row); fractal flames (every preset drawn, with empty borders, and no two named alike; random flames the same for the same seed, and most seeds plausible; the Sierpinski tetrahedron's hole; a flame being changed compiled as a draft, in the same box, and in full again as a scene that never drafted has it); the fractal catalog (every formula well formed, read and written back, finite and its estimate never much steeper than the distance; the cube fractals against their definitions; the originals across their parameters' ranges; with a GPU, every one drawn as the CPU draws it); document versions; the commands' and the MCP tools' names and schemas.
- `tools/parity.sh out-dir [baseline-dir]`: every saved scene on CPU and GPU (320 x 180, 8 frames, about 10 seconds); fails when more than 1% of a scene's pixels differ visibly between them (5% path traced); with a baseline folder it lists what a change did to every scene: run it into a folder before a change and into another after.
- `tools/generators-check.sh`: every generator in `tools/scenes` (the bonsai with another seed too, the ones that add to a scene onto a copy, settling) into a temporary folder, and every scene they write loading whole.
- `tools/mcp-check.sh`: the MCP server driving a headless viewer: opening, adding, updating, undoing, a refused edit, commands by name (and ones that cannot run), the quick save, a screenshot, saving and failing to save, game mode, screenshots carrying their moment and opening as it (the free camera, and the walker at its height), get_out (the walker stuck in a fractal at 10 nm, then the camera), things falling drawn anew frame after frame (after screenshots taken while the view moved, the next moving frame was once due seconds later), a screenshot while they fall (the view drawn whole for it, though a moving view is drawn at fewer pixels), the scene held still and let go on, a view saved, gone back to and in the scene's document, a glide round a point and one through the saved views, a turntable recording started and stopped, waiting for a recording, a glide and a time; and in a second viewer where the pointer counts as at work all the time, a change of a fractal flame showing as a draft, a screenshot and a rendered video of it being of the flame in full, the flame drawn in full by itself once drafts are over (the preference turned off), a moving frame's bounces (four of the eight set; all with `motion_bounces` 0), water's kernels begun once for each set of shape structures its ducks take it through, and a screenshot of the showcase, whose fountain never rests, answered at once and of the view whole.
- `tools/gui-check.sh`: the interface, headless: both kinds of screenshot, a recording, the Open, Preferences and Help windows, the object list's tree and its filter, game mode floating in deep water, the gravity gun sending a crate off, the showcase (whose fountain never lets it settle) gathering samples once it is held still, and with it running drawn as a moving view at fewer pixels (whole with the preference off; an emitter with nothing in flight leaving the view still; a sea with its waves moving likewise, in direct light where it is path traced; the bonsai in a large window at no less than a third of the view each way, and a frame every beat again once a key is held), the wheel's step eased (and at once with the preference off), a saved view glided back to (and in game mode turned to, the walker staying), the views flown through, a ring dragged with Ctrl turning in steps of 15 degrees, the selection nudged with Ctrl and the arrows, everything framed with nothing selected, the view orbiting the point in its middle, looking from an axis, the camera sent once around, copy and paste, the lens focused on a point clicked, unsaved edits kept as the window closes and recovered, a scene opened in a large view starting with a frame of 600,000 pixels at most, a moving view traced with four of a scene's eight bounces and a still one with all, a flame's seed dragged with the pointer (a draft while the button is down, the flame in full when it is let go; in full at every step with the preference off).

Not covered: real mouse and keyboard input on a real desktop (the checks inject keys and buttons), the egui layout itself (looked at, not asserted), the microphone, NVENC on other hardware.

`RAY_BENCH_SLICED=1` with `--bench` traces every pass as the viewer traces a still view's while someone is at the controls (the GPU's part in chunks), to measure what that costs. `RAY_PASS_LOG=1` makes the viewer log every pass on stderr (the job, its size, its mode, whether it is a moving view's, its bounces, the samples so far and added, what the GPU and the CPU each took and the GPU's share of the rows, the time since the last pass): where a frame's time goes, for a video's frames as for a view.

`RAY_DROP_ALL=1` with `--drop N` lets every movable object fall too (Drop all), printing when each comes to rest; `RAY_DROP_FPS` sets the frame rate the physics steps at (default 60). `--time T` sets the water's clock (its waves as at T seconds) and the stars' twinkle, and `RAY_TEST_RIPPLES="x,z,age,height;..."` adds ripples, to test moving water headless.

## Profiling

```
cargo build --profile profiling --features profile
RAY_PROFILE=out.svg target/profiling/ray saves/showcase.json --out shot.png --device cpu --frames 20 --bench
```

The `profile` feature adds a sampling profiler (pprof, driven by SIGPROF, so it needs no perf permissions) and an allocation counter in place of the global allocator. The `profiling` build profile is release plus line tables, so inlined functions keep their names. It works for headless renders and for the viewer; the report is printed when the program ends.

| variable | |
| --- | --- |
| `RAY_PROFILE=out.svg` | write a flame graph, and print the time per thread, per function (self and total) and per source line. Time in the SIMD and vector helpers (`simd.rs`, `math.rs`) is charged to their callers; library code is named with its nearest caller in ray |
| `RAY_PROFILE_ALLOCS=N` | record the call stack of every Nth allocation and print the places that allocate most. The stacks stay in memory until the end, so the live heap climbs while it records |
| `RAY_PROFILE_THREAD=T` | report only the threads whose names start with T: in the viewer `ray` (the UI), `render` and `trace N` (the workers) |
| `RAY_PROFILE_TOP=N` | rows per table (default 25) |

With the feature, `--bench` also prints each frame's allocations and the live heap, and the viewer's `RAY_TEST_SHOT` log does the same every five frames. Heap figures leave out the profiler's own tables (about 140 MB).

## Measured (Core Ultra 9 285K, 24 threads, 1280x720, Direct mode, 2 bounces, idle machine)

| scene | what | frame |
| --- | --- | --- |
| `showcase` | 14 objects: CSG, metaballs, twist, displacement, gyroid, Menger, Mandelbulb, glass, chrome | 16-18 ms |
| `landscape` | 512 m eroded terrain (1M samples), water, Menger structures, crystals | 17 ms |
| `fractals` | Mandelbulb, Mandelbox, Julia, Sierpinski, Menger | 55 ms |
| `stress-1600` | 1,600 objects (spheres, boxes, tori, blended SDF figures) through the BVH | 16 ms |
| `infinite` | infinitely repeated CSG arches and glass orbs | 17 ms |

GPU (RTX 5080) beside the CPU, `showcase`, Direct, 4 bounces, 1 spp. The machine was busy: load average about 18 on 24 threads, and another program using about 20% of the GPU. Times are medians and swing by ±30%.

| size | GPU + CPU | GPU only | CPU only |
| --- | --- | --- | --- |
| 640x360 | 4.3 ms | 3.9 ms | 8.4 ms |
| 1280x720 | 9.9 ms (GPU 91% of rows) | 11.9 ms | 33 ms |
| 2560x1440 | 43 ms | 45 ms | 134 ms |

Below about 640x360 the GPU's fixed cost per frame leaves little to share.

How many objects hold 30 fps, at 1300x1152 (the render size of the viewer as it was open on this desktop), Direct, GPU + CPU, every object in view (scattered over a 32 x 42 m patch of floor in front of the camera). Another program was using about 7 cores and part of the GPU, so frame times are the faster quartile of 32 frames (the medians were 3 to 5 ms higher):

| objects | 30 fps holds at | fails at |
| --- | --- | --- |
| spheres and boxes (exact) | 11,200 (32.3 ms) | 12,000 (34.5 ms) |
| rounded boxes, tori, capsules, cylinders, blended pairs (marched) | 4,400 (32.3 ms) | 4,800 (36.3 ms) |
| cars of 6 parts (rounded boxes and cylinders in one union) | 550 (31.8 ms) | 600 (34.6 ms) |

What costs is what is on screen: the same 12,000 primitives spread over four times the area took 27.6 ms, and 600 cars 22.7 ms. Doubling the objects adds 3 to 8 ms, and the GPU's share of the rows falls from about 90% to 35% as they grow, so the CPU carries more of the frame.

`nurbs` (7 surfaces, 184 patches, two of them glass) at 1300x1152 on the same busy machine: 26 ms with GPU + CPU (fastest quartile; median 33 ms), 58 ms CPU only.

## Scene format

Every field has a default. The shortest scene is `{"objects": [{"type": "sphere"}]}`. The `saves/` files show most features.

```jsonc
{
  "camera": { "position": [0, 2, 8], "look_at": [0, 1, 0], "fov": 60, "speed": 5 },  // or "yaw"/"pitch" in degrees
  "environment": { "preset": "golden", "sun_azimuth": -40, "sun_elevation": 35, "fog_density": 0.002, "clouds": 0.3, "gravity": 9.81 },
  "render": { "mode": "path_trace", "bounces": 4, "exposure": 0.8, "aperture": 0.01 }, // any panel setting
  "views": [ { "name": "from above", "position": [0, 12, 0.1], "pitch": -85, "fov": 50 } ],  // views to come back to (Ctrl+1 to 9, --view)
  "materials": { "gold": { "color": [1, 0.76, 0.33], "metallic": 1, "roughness": 0.15 } },
  "lights": [ { "position": [3, 1, 2], "color": [1, 0.6, 0.3], "intensity": 6, "range": 6 } ],
  "objects": [ { "type": "sphere", "radius": 1, "position": [0, 1, 0], "material": "gold" } ]
}
```

### Objects

Each entry of `objects` is one top-level object with its own bounds. Objects never blend into each other; shapes that should blend go into one object's tree (a `union` with `smooth`). An object that does not compile (a bad edit) is left out and named in the error banner; the rest of the scene goes on working, and Ctrl+Z undoes the edit. Changing a NURBS profile's points or degree resets knots that no longer fit.

A plain sphere, unrounded box or plane at the top level is intersected exactly, as are NURBS surfaces (`nurbs`, `revolve`). Any other tree compiles to a signed-distance program that is sphere-traced inside its bounding box.

Fields that every node takes:
- `position`, `rotation` (Euler degrees, applied x, then y, then z) and uniform `scale`;
- `material` (a name, or an inline material);
- `name`;
- `disabled`.

Fields for top-level objects only:
- `shadow` (whether it casts shadows; glass and water default to false);
- `step` (a march step multiplier below 1 for shapes whose distance estimate overshoots);
- `bound` (a bounding radius);
- `friction` (0.5), `bounce` (0.15), `locked` (false), `gravity` (true) and `mass` (automatic: the material's `density` times the volume, else from the size), for drag and drop.

| type | fields (defaults) |
| --- | --- |
| `sphere` | `radius` (1) |
| `box` | `size` ([1,1,1], full size), `rounding` (0) |
| `plane` | `normal` ([0,1,0]), `offset` (0) |
| `torus` | `radius` (1), `thickness` (0.25) |
| `cylinder` | `radius` (0.5), `height` (1) |
| `cone` | `radius` (0.5, bottom), `top_radius` (0), `height` (1) |
| `capsule` | `a`, `b` (the ends), `radius` (0.25) |
| `ellipsoid` | `radii` ([1, 0.5, 0.75]) |
| `octahedron` | `size` (1) |
| `gyroid` | `frequency` (1), `thickness` (0.1): infinite, so intersect it with something |
| `menger` | `iterations` (4): fills [-1, 1]^3; use `scale` |
| `mandelbulb` | `power` (8), `iterations` (8) |
| `mandelbox` | `fold_scale` (2; negative values work), `iterations` (12), `min_radius` (0.5) |
| `julia` | `c` ([-0.2, 0.6, 0.2, 0.2], a quaternion), `iterations` (10) |
| `sierpinski` | `iterations` (8) |
| `metaballs` | `balls` ([{`center`, `radius`}]), `blend` (0.5) |
| `union`, `intersection`, `difference` | `children`, `smooth` (0 = sharp; otherwise the blend radius). `difference` is the first child minus the rest. |
| `repeat` | `period` ([x, y, z]; 0 = not repeated on that axis), `count` (optional [x, y, z]: limited to +-count cells, otherwise infinite), `child` |
| `mirror` | `axes` ("x", "xz", ...), `child` |
| `twist` | `amount` (radians per unit of height), `child` |
| `bend` | `amount` (radians per unit along x), `child` |
| `round` | `radius`, `child` |
| `shell` | `thickness`, `child` |
| `displace` | `amplitude` (0.1), `frequency` (1), `octaves` (3), `child`: Perlin fBm on the surface |
| `relief` | `pattern` ("ripples"; any material pattern), `frequency` (4 cells per metre), `depth` (0.03; negative carves), `warp`, `sharpness` (1), `child`: the surface moved by the pattern, so the outline changes too. Steep patterns (bricks, grid) march more slowly. |
| `slice` | `normal` ([0, 0, 1]), `offset` (0), `thickness` (0), `child`: the child cut by a plane; what lies beyond `offset` along `normal` is gone (with a `thickness`, only a slab that thick is kept). For seeing inside a fractal. |
| `apollonian` | `fold` (1.1), `iterations` (8): an Apollonian packing of spheres; infinite, so intersect it with a box (Add gives it one) |
| `kifs` | `fold_scale` (3), `offset` ([1, 1, 1]), `angles` ([0, 0, 0]: a rotation inside each fold), `iterations` (6): a kaleidoscopic IFS |
| `kleinian` | `fold_box` ([0.8, 0.95, 0.8]), `inversion` (1), `iterations` (8): a pseudo-Kleinian; infinite, intersect it with a box |
| the fractal catalog | 66 more fractal types, each with parameters of its own and `iterations`: the box folds (`amazing_surf`, `kalibox`, `mandalay`, `kaliset`, `bulbbox`), bulbs, other algebras, sphere and torus fractals, geometric solids, 4D slices and more. [docs/FRACTALS.md](docs/FRACTALS.md) lists them all with their parameters; the help screen and the inspector describe every parameter |
| `flame` | `preset` ("wildfire"; jellyfish, seahorse, rosebud, spiral, nautilus, bloom, dandelion, veil, comet, supernova, galaxy, saturn, cumulus, snowflake, pearl, cobra, anemone, starfish, diatom, fern, ivy, orchid, reeds, genie, lantern, pagoda, infinity, centurion, sierpinski, or random), `seed` (0: which random flame), `transforms` (the flame's own maps instead: `weight`, `color`, `matrix`, `offset`, `variations`, `power`), `final`, `symmetry` (1; combined with a preset's own), `palette` ("fire"), `colors`, `points` (16 million), `resolution` (128 voxels), `size` (2 m), `density` (16), `glow` (3), `gamma` (1.5): a 3D fractal flame, drawn into a grid of voxels and rendered as a volume. Top level only. See below, and [docs/fractals/flame.md](docs/fractals/flame.md). |
| `group` | `children`: whole objects kept together (a building of several parts, a city block, a balloon). Each member is an object of its own (any kind, NURBS and clouds too; it renders as fast as on its own), placed in the group's frame; the group's `material`, `shadow`, `friction` and `bounce` are its members' where they have none. Unless `locked`, the group falls, is carried and is thrown as one body, its members colliding as one shape (when every member is a distance shape: a NURBS surface, cloud, terrain or water member keeps the group where it is; a member's own `locked` is ignored). Groups nest. Click a member in the view to select it; the inspector's *Into group* / *Out of group* move objects in and out where they stand, and *Wrap in > group* makes one. |
| `emitter` | `rate` (2 a second), `lifespan` (8 s; 0 = for ever, up to `max`), `grow` (0.3 s), `fade` (0.6 s), `speed` (2.5 m/s), `spread` (20 degrees around its +y), `physics` (true: the copies are bodies that bounce, pile up and float; false: they fly through everything), `max` (40), `visible` (true: a small glowing nozzle), `seed`, `emit` (the object to send out, any shape with its own material; `gravity: false` makes copies rise or fly straight): sends out copies of `emit` (smoke as small clouds, sparks, fountains, balls). Top level only. The copies are not saved and are on the physics' clock. |
| `terrain` | `size` (512 m), `resolution` (1024), `noise` ("eroded", "perlin", "ridged", "billow", or "flat": level ground at `base`, e.g. the checkerboard floor), `height` (70), `base` (18), `frequency` (0.0075), `octaves` (8), `seed`, `rim` (bowl radius, 0 = none; with `rim_height`, a ring of mountains that high instead, rising from the rim and falling away again over `rim_width`, 200 m, its crest halfway), `island` (radius: the ground sinks under the sea toward it, the coast following the noise; 0 = none), `cap` (max height), `relax` (0.65), the colours `rock` / `grass` / `snow` / `sand`, `snow_line`, `sand_line`. Top level only. |
| `water` | `level` (0), `waves` (1: wave height, 0 = mirror-flat), `wave_speed` (1): an infinite plane with waves, refraction, absorption and caustics. Top level only. With the render setting `animate_water` its waves move. The Lighting panel has sliders for both. |
| `nurbs` | `points` (rows along u of [x, y, z] or [x, y, z, weight]; default a 2 m sheet with a bump and a dip), `degree` ([3, 3]; 1 to 3 each way), `knots_u`, `knots_v` (clamped; default even), `solid` (false: an open sheet, seen from both sides). Alone it is traced exactly; in a boolean or under a modifier it is a distance leaf (see NURBS below). |
| `revolve` | `profile` ([radius, height] or [radius, height, weight] control points, bottom to top; default a vase with 3 cm walls), `degree` (3), `knots` (clamped; default even), `angle` (360), `solid` (default: when the profile ends on the axis at both ends or loops). The profile turned about the y axis with the exact rational circle. Alone it is traced exactly; in a boolean or under a modifier it is a distance leaf (see NURBS below). |

### Materials

| field | default | |
| --- | --- | --- |
| `color` | 0.7 | albedo, `[r, g, b]` or a grey value |
| `roughness` | 0.6 | 0 = mirror |
| `metallic` | 0 | |
| `emission` | 0 | makes it a light: each glowing part is a sphere light of its size, sampled at a random point of its disk, so its shadows are as soft as it is big (they smooth out as samples accumulate) |
| `transmission` | 0 | 1 = clear dielectric |
| `ior` | 1.5 | |
| `absorption` | 1 | how fast transmissive material absorbs the complement of `color`, per metre |
| `texture` (or `pattern`) | none | "checker", "grid", "noise", "marble", "wood", "cells", "cracks", "spots", "stripes", "bricks", "hexagons", "waves", "ripples", "scales", "weave", "windows" (facades: a window per 1 x 1.4 cell, a share of them lit, more on some floors; roofs plain; use world space), "orbit" (fractals: colours by the orbit trap), "terrain", "water" |
| `bump_pattern`, `bump_scale` | the colour pattern | a relief of another pattern than the colours' (and its own scale) |
| `color2`, `roughness2`, `metallic2`, `emission2` | | the values the pattern blends to (default: the first ones; `color2` a darker `color`) |
| `texture_scale` (or `scale`) | 1 | pattern frequency |
| `warp` | 0 | noise distortion of the pattern |
| `sharpness` | 1 | contrast of the blend |
| `bump` | 0 | relief from the pattern (negative raises the second phase) |
| `space` | object | "world" fixes the pattern in space |
| `density` | none | kg per cubic metre: an object's mass is this times its volume unless it has a `mass`; under 1000 it floats (the library's materials all have one) |
| `light_range` | automatic | metres the light of its emission reaches: it fades smoothly to nothing there |

### Environment

- `preset`: one of fraktal256's palettes, "golden", "dusk", "frozen" or "storm".
- `sun_direction`, or `sun_azimuth` and `sun_elevation`.
- `sun_color`, `ambient`, `sky_zenith`, `sky_horizon`, `fog_color`.
- `fog_density` (per metre) and `clouds` (cover, 0 to 1).
- `haze_density` (per metre, 0 by default: none), `haze_top` (the height it reaches up to; none: everywhere) and `haze_color` (the share of each colour it scatters, white): air the light shows in (see Haze below).
- `gravity`: m/s² straight down, Earth's 9.81 when not given (Mars 3.71, the Moon 1.62, 0 for none): what dropped objects, emitted copies, floating in water and game mode's walker feel.
- `sun_level` and `ambient_level` (multipliers, 1).
- `time_of_day` (hours, 0 to 24; the Lighting panel's slider): the sun rises at 6 in the east, is highest at 12 and sets at 18 in the west. With it, `sun_azimuth` and `sun_elevation` give the noon position (default 180, toward +z, and 60). Low down, the sunlight crosses more air, so the light and the sky near the sun redden; after sunset the glow lingers, the sky darkens and the stars come out; the full moon, opposite the sun, is drawn and lights the night (its shadows too). The palette's colours are its noon.
- `sky`: "day" (the default), "stars" (a night sky) or "off" (black). The sky also lends its light to the fog's own colour and to the water's deep colour, so with `sky` off and both levels at 0, glowing objects are the only light: without any, the image is exactly black.

**Haze** is air the light shows in: the sun, the sky and lamps light it only where they reach, so light falling through gaps (a window, a canopy, a fractal's holes) shows as shafts, and shadows fall through the air. It dims what lies behind it as the fog does, and scatters light toward the eye: the sun's mostly forward (bright looking toward the sun, Henyey-Greenstein, as the clouds), a lamp's as a glow around it, the sky's by how open it is overhead (dark under a canopy or in a room, a soft shadow ray straight up). Each sample, both renderers pick points along every ray segment in the haze as it would scatter there (more of them near) and send shadow rays from each toward the sun, the sky and every lamp, so the shafts come out smooth as samples accumulate (in a screenshot rendered whole, or a steady video). Its density is the scene's (Environment > Haze); the Render panel's *haze strength* multiplies it (0: none), *haze detail* is how many points (1 to 16; 2 by default: more is smoother sooner, each another set of shadow rays) and *haze contrast* bends its light along a curve (1: as lit; more keeps the sunlit haze, strengthens brighter and weakens dimmer, for more defined beams). Thick haze suits small things: a walker a centimetre tall in a fractal wants tens per metre and a top just above it, a room a few tenths. Haze above `haze_top` is clear, so the sky shows through. `saves/sunbeams.json` shows it off. The GPU's shader holds the haze's code only when the scene has haze (its shadow rays are another copy of the scene's distance). After a diffuse bounce, haze gets the sky's light only. Not yet: haze under water, the headlight in haze, and haze lit by glowing objects.

Stars twinkle a little (Render panel, *twinkling stars*). The twinkle is added in the post pass to the sky that shows, so the traced image keeps accumulating underneath.

A **cloud** (`"type": "cloud"`, Add > Landscape > cloud) is a volume, as Blender makes them with a Principled Volume and a noise texture on a domain mesh. Its domain is a smooth union of `puffs` (balls in the cloud's own metres; left out, a cumulus about 13 m across, flat underneath). Turbulence noise (`turbulence` 0 to 4, default 0.75: 0 smooth puffs, 2 to 4 torn and ragged; `frequency`; `detail`, 1 to 8 octaves, default 5; `seed`) pushes the domain's surface in and out into billows and thins the edges into wisps. `wisps` (0 to 1) carves the inside into filaments with a finer noise, so the cloud's inner structure shows; with a low `density` (0.3 to 0.6) the cloud turns smoky and see-through. Each finer octave keeps 70% of the last one's strength (Blender's roughness), so `detail` adds visible finer billows. The density fades in over `softness` metres (default 0.25: larger is hazier, and blurs the fine detail) and is scaled by `density` (default 1.5). `stretch` [x, y, z] makes it longer or flatter along its own axes, on top of `scale` (Scale handles with Shift). Both renderers march through it: 40 steps along the view ray, and from each a 4-step march toward the light for its self-shadowing; scattering with a forward and a back lobe (the silver lining when looking toward the sun), a lift for light scattered many times, and the sky's fill light. After sunset it is lit by the sun's lingering glow while that is brighter than the moon, so high clouds turn pink from below. Shadow rays march through clouds too (more coarsely), so they cast soft, partial shadows. Clouds are not objects: rays pass through them, physics ignores them, and they have no outline when selected (their handles show; click one to select it). The material setting `translucency` is a cheaper, surface stand-in for leaves or paper.

A **fractal flame** (`"type": "flame"`, Add > Fractals > flame) is a volume too: Scott Draves's flame algorithm in three dimensions. A few affine maps, each bent by nonlinear variations (sinusoidal, spherical, swirl, julia3d...), are applied in random order (the chaos game); the points the orbit visits are counted into a grid of voxels (`resolution` along its longest side) on all cores when the scene is compiled, about a tenth of a second for the default 16 million `points` on 24 threads (longer with more points), and kept while only the flame's place, `glow` or `density` change. While a slider or a number of the flame is dragged in the viewer it is drawn as a quick draft at every step (half the `resolution`, an eighth of the `points` and no more than four million, in the same box: a fifth of the time or less, and the flame a little out of focus), then in full when the drag is let go (Preferences > Performance > *draft flames while dragging*; off, it is drawn in full at every step); a screenshot, or a video rendered a whole frame at a time (`render_video`, a steady recording, a turntable), begun meanwhile is of the flame in full, while a recording of the window (F10) shows what the window shows, drafts too. The GPU is handed the changed flame's grid alone, into the room its buffer has (the other flames' stay where they are). A voxel's density is the log of its count, raised to 1 / `gamma`; its colour is the average of its points' palette colours. The renderers march through the grid like a cloud's: it glows (`glow`), scatters the sun and the sky in its colours, and stops light (`density`, the optical depth across the whole flame; 0 for glow only), so it casts a soft shadow. `preset` picks one of 30 ready-made flames (galaxy, snowflake, starfish, diatom and pagoda with a symmetry of their own); `random` a random one for every `seed`; `transforms` gives the maps outright. [docs/fractals/flame.md](docs/fractals/flame.md) has the formulas.

Terrain gets fine detail close up: grit in the colour at 25, 7 and 2.5 cm and small bumps in the shading, from noise on the three axis planes (so it is not stretched down slopes), each layer fading out as it shrinks below a couple of pixels.

A **NURBS surface** (`nurbs`, or `revolve` for a profile turned about the y axis) is traced exactly, without a mesh. When the scene is compiled, knot insertion cuts it into rational Bézier patches (raised to bicubic, so one evaluator serves degrees 1 to 3), and each patch is halved until its pieces are nearly flat (no control point more than 2% of the piece's size off the straight lines through its corners; a sphere has 8 patches and about 1,700 pieces). With positive weights a patch stays inside its control points, so their boxes bound the pieces in a small BVH of their own. A ray that crosses a piece's box before its nearest hit so far is written as two planes and Newton's method solves for (u, v) where the surface meets both, from the piece's centre (the GPU reads the patch's 16 control points as 16 vec4 loads); a hit at a grazing angle tries four more starts, since a grazing ray can cross one piece twice. The normal comes from the patch's two tangents (at a pole, where a profile touches the axis, from a point just beside it). Shadow rays stop at the first hit. AO and physics need distances: Gauss-Newton projects the point onto each nearby piece; AO lets a small, far box stand in for what it holds. A closed surface (`solid`) has an inside, so glass refracts through it and its distance is signed; an open one shows both sides. Weights make exact conics: `revolve` builds its circles that way, and a profile of two quarter circles (weights √½ on the corners, knots [0,0,0,0.5,0.5,1,1,1]) makes an exact sphere; `saves/nurbs.json` has a torus too. In a `union`, `intersection` or `difference`, or under a modifier (`twist`, `shell`, `round`, `displace`...), a NURBS surface is a leaf of the shape's distance program instead, so it blends (`smooth`), cuts and bends like any other shape: its signed distance comes from a 48 x 48 x 48 grid of samples over its box (built once, in a few milliseconds, kept with the surface), within half a cell of the truth, and near the surface from the pieces within the grid's estimate (exact). A solid surface has an inside, so a difference cuts it properly; an open sheet acts as a surface of no thickness. It is several times slower than the same surface alone (the march evaluates it at every step); fine for a few objects. The Scale handles with Shift stretch the control points (a revolve's heights, or its radii all round).

### Lights

A light is any object whose material has emission. The scene panel's **+ Light** (or Add > light) adds a ready-made one: a small glowing sphere with `gravity: false`, so it can be dragged anywhere and stays there. Older scenes' `lights` (point lights) load as such spheres, 0.12 m across, as bright a couple of metres away as the old light was.

## Driving the viewer from an AI assistant (MCP)

`ray mcp` is an MCP server (stdin / stdout) that drives the running viewer through a control socket (`$XDG_RUNTIME_DIR/ray-viewer.sock`, or `RAY_SOCKET`; `RAY_NO_SOCKET=1` turns it off). The viewer applies each command on its next frame; every edit is first compiled, so a bad node is refused with the reason and the scene stays as it was, and every edit can be undone. `.mcp.json` registers it for Claude Code started in this folder; elsewhere, `claude mcp add ray -- <path>/target/release/ray mcp`. A screenshot waits for the image to show the latest changes and gather `samples`, except while water moves or objects fall (the image restarts every frame), when a current image is returned at once.

| tool | |
| --- | --- |
| `viewer_status`, `launch_viewer` | is a viewer running (scene, unsaved edits, and `kept_edits`: unsaved edits an earlier run left of this scene, which `run_command` `recover unsaved edits` brings back; samples; `jobs`: the views sent to the renderer so far, which goes up while anything moves or changes; `flame_drafts`: fractal flames showing as quick drafts because one is being dragged in the window); start one (detached) with a scene |
| `describe_scene_format` | conventions (metres, y up, rotation order, compound objects as `union`), every shape with its fields and an example, the object and material fields |
| `list_materials`, `get_scene`, `list_objects` | the materials (scene and library), the whole document with camera and settings, the objects with their world bounds |
| `add_object`, `update_object`, `delete_object`, `select_object` | edit objects (by index or name); `drop: true` lets it fall and settle |
| `set_material`, `set_environment`, `set_render_settings`, `set_camera` | named materials, sky and lights (`time_of_day`...), the render panel, the view (`position` + `look_at`) |
| `raycast` | the ground's height at (x, z), or a ray's hit: to place things on the land (exact from any distance: a march stops within a pixel's footprint as seen from where it began, 8 cm short on a fractal from 900 m up, so it is begun again just short of its hit, twice) |
| `screenshot` | the view as a PNG (default 800 wide), once it shows the latest changes and has `samples` samples; of a scene in motion (things falling, water moving, an emitter's copies in flight) the picture as it is then, at once: one sample, the view whole (`run_command` pause holds the scene still, and it gathers them) |
| `add_objects` | many objects in one edit (one compile, one undo step) |
| `run_command` | any command of the menus and keys by name (`game_mode`, `record_video`, `reset_scene`, `headlight`, `screenshot`, `get_out`...); one that cannot run now says why, and what one said on screen comes back as `said` |
| `drop_all`, `undo`, `save_scene`, `open_scene`, `quick_save`, `quick_load` | physics, undo / redo, save (as), open (a scene file, or a screenshot: its moment), the quick save slot (F5 / F9) |
| `wait` | until the camera's glides are over, a recording has ended with its file whole, or some seconds have passed (110 at most), instead of asking `viewer_status` in a loop; says whether it was still going at the timeout |
| `hold_keys`, `glide_camera` | keys and mouse buttons held for some seconds (game mode's walking, jumping, growing, the gravity gun, the rocket); the camera eased to a pose, or round a point (`orbit_degrees` about `around`, or about what is in the middle of the view: 360 is once around), or through saved views in one smooth curve (`through_views`: all of them, or those listed) (in game mode it turns the walker; `queue` adds a leg that starts where and when the last ends, for a path); both in the scene's seconds, so they keep time in a steady recording |
| `render_video` | a video a frame at a time at full quality: every frame rendered at its own size (1920 x 1080 by default, whatever the window's) with its samples a pixel, the scene 1/fps on between frames (glides, held keys, game mode, physics and water keep to it); ends by itself after `seconds`; keeps the GPU and the CPU busy at most `max_load` of the time (0.9 by default, so the computer stays usable); `viewer_status` shows the progress and the finished file |
| `set_preferences` | the preferences (File > Preferences): folders, recording (`video_steady`, `video_size`, `video_steady_samples`...), the mouse |

## Layout

| file | |
| --- | --- |
| `src/scene/json.rs` | the file format (serde) |
| `src/scene/mod.rs` | compiling it: materials, environment, objects, the BVH |
| `src/scene/sdf.rs` | shape trees to register programs, with bounds and step safety |
| `src/scene/terrain.rs` | heightmap generation and sampling |
| `src/scene/nurbs.rs`, `src/render/nurbs.rs` | NURBS surfaces to bicubic patches and flat pieces with a BVH; Newton ray hits and distances on eight lanes |
| `src/render/vm.rs` | the 8-lane distance-program interpreter (all primitives and fractals) |
| `src/formulas/` | the fractal catalog: a family to a file, each formula its parameters (packed into twelve floats), bounds, docs and two kernels, eight lanes on the CPU and WGSL for the GPU; a scene's shader gets only the kernels it uses |
| `src/render/trace.rs` | BVH packet traversal, exact shapes, the SDF and terrain marches, shadows, distance queries for AO |
| `src/render/shade.rs` | surfaces, textures, lighting, and the Direct, path-traced and debug integrators |
| `src/render/mod.rs` | frames, accumulation, the tile pass |
| `src/render/post.rs` | bloom, edge AA, tone mapping |
| `src/render/atmos.rs` | sky and fog |
| `src/render/pattern.rs` | procedural patterns (Voronoi, marble, wood, bricks, ...) and bump |
| `src/ui/mod.rs` | the editor: state, view controls, drag and drop, menus |
| `src/ui/inspector.rs` | outliner, inspector, material section |
| `src/ui/materials.rs` | the material library, editor and randomiser |
| `src/ui/physics.rs` | rigid bodies against distance fields |
| `src/ui/game.rs` | game mode's walker: a capsule of spheres against the scene as drawn, jump, leaning rocket pack, growing and shrinking, floating and swimming |
| `src/ui/record.rs` | recording the window to a video through ffmpeg, with the microphone |
| `src/ui/config.rs` | the preferences (`~/.config/ray/config.json`) and their window |
| `src/ui/perf.rs` | CPU and GPU load sampling (/proc, NVML) and the charts |
| `src/ui/panel.rs`, `help.rs`, `schema.rs` | render settings, help screen, the parameter descriptions |
| `src/ui/style.rs`, `actions.rs` | the theme and the property rows every panel uses; the commands with their keys |
| `src/ui/doc.rs`, `render_thread.rs` | the edited document with undo; the background renderer: a moving view drawn once, a still view's passes giving way to a newer view |
| `src/ui/motion.rs`, `display.rs`, `pace.rs` | the moving view's resolution, steered to hold a frame rate; the displays' refresh rates, asked of the desktop; frame pacing measured (`RAY_PACE`) |
| `src/gpu/mod.rs` | the GPU device, buffers, dispatch and read-back |
| `src/gpu/codegen.rs`, `lib.wgsl` | distance programs to WGSL; the renderer as a compute shader |
| `src/main.rs` | the command line and the headless renderer |
| `src/prof.rs` | the sampling profiler and allocation counter (`--features profile`) |
| `src/mcp.rs` | the MCP server (`ray mcp`) |
| `src/ui/remote.rs`, `control.rs` | the viewer's control socket, and the commands it carries out |
| `src/ui/emitter.rs`, `library.rs`, `previews.rs` | emitters and their copies; the material and modifier libraries; their preview renders |
| `tools/demo/` | the demo video: a private headless viewer, the director (each segment a `render_video` take at 1920 x 1080) and the assembly (captions, crossfades); `bulb_dive.py`, a second video, recorded in 7-second pieces that a rerun resumes: into a hole in the Mandelbulb and through a tunnel under its lobes by headlight, its material morphing on the way; `still.py` reads a screenshot's moment (its camera, to start a video from); a 10 s clip of every fractal, at 1920 x 1080: `interiors.py` walks through the classics and `originals.py` through and around the ones made for ray (along paths found by `ray raycast`; `interiors_reel.py` joins them), `catalog_walks.py` the rest of the catalog (inside where a walk has room and a view, else round it, each in a material of its own) and `flame_walks.py` the flames; `previews.py` puts each clip on its fractal's page as a small looping preview (AV1, `docs/images/fractals/anim/`) linked to the clip on Google Drive, and `best_reel.py` cuts the best of them into one reel |
| `tools/readme-images.sh`, `logo.py` | the README's pictures in `docs/images` (the banner is `assets/banner.json` with the name set on it) |
| `tools/scenes/*.py` | the generators of most default scenes (`city.py` writes night-city and `bonsai.py` the bonsai, each with any seed; see `common.py` for how to run them) |

## Limitations and next steps

- **CPU hot spots (profiled, not yet addressed):**
  - `showcase` spends 54% of its CPU time in shadow rays, 43% inside the Mandelbulb. A whole-power Mandelbulb (multiplications instead of exp2(log2)) measured 5-8% slower, and was dropped.
  - `landscape` spends 37% sampling the terrain's heightfield (bilinear heights at 16 march steps a ray).
  - In the viewer, when the GPU takes about 90% of the rows, the idle trace workers spend some 15-20% of their samples spinning for work between frames.

- **GPU:**
  - With the kernel built for the mode and lighting flags, several scenes draw 5-55% faster on the GPU and the others about as before, but `nurbs` about 10% slower ([docs/GPU_PERFORMANCE.md](docs/GPU_PERFORMANCE.md) has the numbers).
  - A pass of several samples a pixel (a video's frames, a full-quality screenshot, `--spp`) is drawn a dispatch a sample: looping over the samples inside the kernel cost each up to four times as much (sixteen samples of showcase at 1920 x 1080: 1.9 s → 0.5 s on the GPU, the same picture to the bit).
  - A wavefront design, which sorts rays by what they hit, would be the larger win. [docs/GPU_PERFORMANCE.md](docs/GPU_PERFORMANCE.md) has a plan for it, and what to try first.
  - A shader build (a new kind of shape tree) takes a second or more the first time (the driver keeps it for the next). In the viewer it is built on a thread of its own, and the CPU draws alone until the GPU joins in; the command line waits for it.
- **NURBS:** surfaces are untrimmed, of degree 3 at most. Inside a boolean or under a modifier a surface is a leaf of a distance program, measured at every step of the march: costly on both devices and far more so on the CPU (in `nurbs-booleans` the CPU's 22 threads took 1.9 microseconds a pixel where the GPU took 43 nanoseconds, so in small frames the CPU sits out). With that scene's objects filling a 3214 x 1958 view a still pass takes 3.3 s, and a moving frame 250 ms at a fifth of the resolution, which is why a view that large goes on down to a tenth there (about 15 pictures a second). Newton can still miss a ray that only grazes a silhouette, which leaves an odd pixel along the edge until the image accumulates. The GPU's share of a NURBS scene is costlier than for the other shapes (each piece a ray reaches is a Newton solve); the GPU's NURBS code is compiled only into scenes that have a surface.
- Per-object profiling (on by default in the viewer) slows rendering by about 10-15%; untick it in Stats for clean speed numbers.
- Physics uses the scene as compiled at the start of each frame for the fixed parts, and up to 64 glowing parts light the scene (the brightest; lit windows glow but light nothing).
- A group with a NURBS surface, cloud, terrain or water among its members cannot move under the physics (handles still move it). Handles move a whole group; a member is placed with the inspector's numbers.
- Close up, the Menger sponge, the Sierpinski tetrahedron and the kaleidoscopic IFS iterate further as the pixels shrink (each level adds smaller copies without moving the larger ones; never fewer than their `iterations`, at most 12 to 24 (the Menger sponge 20 near the camera, see below); Render > Quality > fractal detail turns it off). The escape-time and inversion fractals (Mandelbulb, Julia, Mandelbox, Apollonian, Kleinian) keep their own counts: more iterations reshape them, and close up they turned to smears and dust. How much detail they get is decided once a frame, for each fractal, from the camera's distance to its nearest surface (iterations that changed along a ray made walls across the tunnels the camera was in). The marches, normals and shadows resolve to the pixel's footprint, down to four f32 steps of the point's distance from the object's position: half a micrometre a metre from a fractal's centre. Each distance program works in metres from its own object's position (the march's points are taken relative to it before they are rounded), so that is the camera's distance from the object's centre, not from the world's origin; a fractal 7 m out used to blur into blocks below a tenth of a millimetre. A fixed 4 µm floor came before that, and close up inside a sponge it rounded off holes a few micrometres wide, and drew arcs on the walls where it took over from the pixel footprint. Below about a micrometre at a metre out (a Menger sponge's 12th level, for one 1.5 m across) the floats run out, so the Menger sponge and `slice` go further: they are evaluated from an anchor at the camera. Once a frame, each level's fold at the camera is worked out in f64 (the sponge's frame as an f64 map of the object's, `sdf::Xf`; `render/mod.rs` `anchors`), and every sample adds only its offset from the camera times the fold's slope while it stays on the camera's straight stretch of the fold (past it, the anchor's residue plus the offset: plain f32's precision, where the pixels are coarse anyway). A fold near a wall is a small number, and the offset from the camera is small near it, so f32 holds both finely: within 0.01 nm of an f64 sponge near its surface, where plain f32 was 60 nm off (`render::tests::anchored_menger_matches_f64`), and up to 20 levels. Rays and surfaces carry their offset from the camera (`Ray.od`, `Surf.dp`) so that shadows, reflections, AO and the headlight start from exact points too. An object is anchored when the camera is in its box; when every leaf and slice of it is, its marches' floor follows the offset from the camera instead of the position. Not yet: Sierpinski and the kaleidoscopic IFS (their folds are not a residue), and the camera's own position is f32 in world coordinates (half a micrometre at 6 m from the origin), so moving gets coarse deep inside. Shadow marches stop after 160 steps.
- An emitter that sends out clouds or many glowing copies recompiles the scene as they move; in a scene of a thousand objects (the city) that costs about 20 ms a change, so keep such emitters to small scenes.
- Glowing objects' soft shadows come from sampling a random point of each light per sample: noisy while the view moves, smooth once it is still.
- With `animate_water` the picture changes every frame and never settles into a smooth accumulated image.
- A fractal flame is drawn again whenever its preset, seed, maps, palette, points, resolution or gamma change: as a quick draft while a slider is dragged (in a 3214 x 1958 view of `flames`, a step took 106 ms on the window's thread and its picture 142 ms more; as a draft, 20 ms and 5 ms), so `points` and `resolution` show coarser than the value being set until the drag is let go, and the flame in full then takes its tenth of a second or more once. A value typed, a preset picked and an edit over the MCP draw it in full at once. Its glow lights nothing else, and its detail is the grid's: close up, raise `resolution` and `points`. Two flames at resolution 256 are more than most GPUs take in one buffer (the CPU draws the scene then).
- Volume clouds take light from the sun or moon and the sky only (glowing objects do not light them), single scattering plus an approximation of the rest; the debug views (normals, albedo...) leave them out. Their march has a fixed number of steps, so a very large cloud looks softer than a small one.
- Opaque surfaces whose shading normal (smoothed terrain, bumps) faces away from a grazing ray keep it, tilted toward the ray; it used to be flipped into the surface, which left black blotches on terrain seen low over its slopes.
- Transmissive fractals look dark: inside them the negated distance estimate is not a distance.
- The path tracer has no denoiser. It caps the light one bounce may add to a path that has already bounced off a diffuse surface (8 in the brightest channel): rare paths that find the sun through a glass ball (caustics) or a small lamp were fireflies that more samples hardly averaged out, so the image speckled more as it accumulated. The cap makes such light a little dimmer than it should be; what the camera sees directly, and in mirrors and glass, is not capped.
- Direct mode ignores dispersion. Rough reflections and refraction (frosted glass, brushed metal) blur by scattering each bounce about the mirror or refracted direction (by roughness², as in path tracing): smooth once samples accumulate, grainy while the view moves.

## License

ray is free software: you can redistribute it and/or modify it under the terms of the GNU General Public License as published by the Free Software Foundation, either version 3 of the License or (at your option) any later version. It comes with no warranty. See [LICENSE](LICENSE).

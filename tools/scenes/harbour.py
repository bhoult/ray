"""Writes saves/harbour.json: a small old harbour at sundown, made to be walked
in (Tab): a stair down to the quay, a tavern with a fire and an upper floor, a
jetty with boats to step onto, a mole with a wall walk, a lighthouse to climb,
steps into the water, and loose things to shove, roll and shoot.

    python3 harbour.py ../../saves

Metres; the sea is at 0. The quay runs along z on the water's west side (its
houses at x < -7 face +x), the mole along x closes the harbour at the far end,
the lighthouse stands at its tip.
"""
import json, math, random
from common import write, r

R = random.Random(5)

QUAY = 0.75            # the quay's height: a swimmer climbs out onto it
RISE = 0.17            # a step
FRONT = -7.0           # the houses' fronts
TERRACE = QUAY + 16 * RISE
MOLE = (-38.4, -34.0)  # the mole, from its sea side to its harbour side
WALK = QUAY + 12 * RISE      # the wall walk along it, and the lighthouse's foot
LIGHT = (37.0, -36.6)  # the lighthouse's middle


def box(lo, hi, mat, **kw):
    """A box by its two corners."""
    return {"type": "box", "size": r([b - a for a, b in zip(lo, hi)], 3), "position": r([(a + b) / 2 for a, b in zip(lo, hi)], 3), "material": mat, **kw}


def view(name, at, to, fov):
    """A saved view from `at` toward `to`: a view is kept as angles, not as
    what it looks at (forward is -sin yaw, -cos yaw)."""
    dx, dy, dz = (b - a for a, b in zip(at, to))
    return {"name": name, "position": r(list(at), 2), "yaw": r([math.degrees(math.atan2(-dx, -dz))], 2)[0], "pitch": r([math.degrees(math.atan2(dy, math.hypot(dx, dz)))], 2)[0], "fov": fov}


def block(size, pos, mat, rot=None, **kw):
    o = {"type": "box", "size": r(list(size), 3), "position": r(list(pos), 3), "material": mat}
    if rot:
        o["rotation"] = r(list(rot), 2)
    o.update(kw)
    return o


def boards(lo, hi, mat, across, **kw):
    """As box(), of boards laid side by side along `across` (x or z)."""
    o = box(lo, hi, mat, **kw)
    a, b, c = o["size"]
    o["size"], o["rotation"] = ([b, a, c], [0, 0, 90]) if across == "x" else ([a, c, b], [90, 0, 0])
    return o


def cyl(radius, height, pos, mat, rot=None, **kw):
    o = {"type": "cylinder", "radius": r(radius, 3), "height": r(height, 3), "position": r(list(pos), 3), "material": mat}
    if rot:
        o["rotation"] = r(list(rot), 2)
    o.update(kw)
    return o


def ball(radius, pos, mat):
    return {"type": "sphere", "radius": radius, "position": r(list(pos), 3), "material": mat}


def group(name, children, pos=None, rot=None, **kw):
    o = {"name": name, "type": "group", "locked": True}
    if pos:
        o["position"] = r(list(pos), 3)
    if rot:
        o["rotation"] = rot
    o.update(kw)
    o["children"] = children
    return o


def wall(axis, at, thick, a, b, y0, y1, mat, holes=()):
    """A wall across `axis` ("x" or "z") from `at` to `at` + `thick`, running
    from a to b along the other one, as boxes round its holes (each from, to,
    sill, head)."""
    out = []

    def piece(u0, u1, v0, v1):
        if u1 - u0 > 0.005 and v1 - v0 > 0.005:
            lo, hi = ([at, v0, u0], [at + thick, v1, u1]) if axis == "x" else ([u0, v0, at], [u1, v1, at + thick])
            out.append(box(lo, hi, mat))

    u = a
    for h0, h1, sill, head in sorted(holes):
        piece(u, h0, y0, y1)
        piece(h0, h1, y0, sill)
        piece(h0, h1, head, y1)
        u = h1
    piece(u, b, y0, y1)
    return out


def stairs(start, going, width, n, mat, run=0.28, rise=RISE, foot=None):
    """n steps up from `start` (the middle of the foot of the first) toward
    `going` (+x, -x, +z, -z), each a block down to `foot`."""
    ax, s = going[1], 1 if going[0] == "+" else -1
    x, y, z = start
    foot = y if foot is None else foot
    out = []
    for i in range(n):
        d0, d1 = sorted((s * i * run, s * n * run))  # (each goes on under the ones above)
        top = y + (i + 1) * rise
        lo_y = foot if i == 0 else top - rise
        if ax == "x":
            out.append(box([x + d0, lo_y, z - width / 2], [x + d1, top, z + width / 2], mat))
        else:
            out.append(box([x - width / 2, lo_y, z + d0], [x + width / 2, top, z + d1], mat))
    return out


objects = []

# ---- the sea, its bed in the harbour, and the land behind the houses
objects += [
    {"name": "sea", "type": "water", "level": 0, "waves": 0.35},
    {"name": "headland", "type": "terrain", "noise": "eroded", "position": [-95, 0, -46], "size": 520, "resolution": 1024, "height": 46, "base": 6,
     "frequency": 0.008, "octaves": 8, "seed": 11, "island": 200, "sand_line": 1.0, "snow_line": 300, "grass": [0.12, 0.2, 0.06]},
    {"name": "far island", "type": "terrain", "noise": "eroded", "position": [250, 0, -230], "size": 330, "resolution": 256, "height": 46, "base": 2,
     "frequency": 0.011, "octaves": 6, "seed": 4, "island": 150, "sand_line": 1.0, "snow_line": 300, "grass": [0.12, 0.2, 0.06]},
    box([-7, -4.6, -34.2], [44, -3.6, 24], "sand bed", name="harbour bed", locked=True),
]

# ---- the quay, the terrace over it and the stair between them
ground = [
    box([-24, -5, -34.0], [-0.55, QUAY, 8.0], "quay cobbles"),
    box([-0.55, -5, -34.0], [0, QUAY, 8.0], "granite kerb"),
    box([-24, -5, 8.0], [0, QUAY, 24], "harbour wall"),
    box([-0.02, -0.5, -34.0], [0.03, 0.32, 24], "wet stone"),
    # the terrace, its parapet toward the water and the back of it
    box([-24, QUAY, 12.48], [0, TERRACE, 24], "harbour wall"),
    box([-24, TERRACE, 12.48], [0, TERRACE + 0.01, 24], "quay cobbles"),
    box([-0.45, TERRACE, 12.48], [0, TERRACE + 0.85, 24], "harbour wall"),
    box([-0.52, TERRACE + 0.85, 12.4], [0.07, TERRACE + 0.97, 24], "granite kerb"),
    box([-7, TERRACE, 22], [0, TERRACE + 3.2, 22.6], "harbour wall"),
]
ground += stairs([-4.0, QUAY, 8.0], "+z", 5.2, 16, "granite steps")
# the stair's cheeks: one against the houses, one toward the water, stepped
for i in range(4):
    z0 = 8.0 + i * 1.12
    ground.append(box([-1.4, QUAY, z0], [-0.95, QUAY + 0.75 + (i + 1) * 4 * RISE, z0 + 1.12], "harbour wall"))
    ground.append(box([-1.46, QUAY + 0.75 + (i + 1) * 4 * RISE, z0 - 0.05], [-0.89, QUAY + 0.85 + (i + 1) * 4 * RISE, z0 + 1.12], "granite kerb"))
objects.append(group("quay", ground))

for x, z, k in ((-3.7, 5.2, 1.0), (-2.6, -11.9, 0.8), (-4.6, -23.6, 1.15), (16.5, -35.6, 0.9)):
    objects.append({"name": "puddle", "type": "union", "position": [x, QUAY, z], "scale": k, "rotation": [0, r(40 * z), 0], "locked": True, "shadow": False, "material": "puddle", "children": [
        {"type": "cylinder", "radius": rad, "height": 0.008, "position": [px, 0, pz]} for px, pz, rad in ((0, 0, 0.55), (0.45, 0.14, 0.42), (-0.5, 0.1, 0.38), (0.82, 0.3, 0.24), (-0.2, 0.38, 0.33), (0.2, -0.36, 0.3))]})

# steps along the quay's face into the water
objects.append(group("water steps", stairs([0.85, -2.0, -18.0], "+z", 1.7, 18, "wet steps", run=0.3, rise=(QUAY + 2) / 18, foot=-4)
                     + [box([0, -4, -12.6], [1.7, QUAY, -11.6], "wet steps")]))

# ---- the mole, the wall on its sea side with a walk on top, and its stairs
mx = LIGHT[0]
mole = [
    box([-24, -5, MOLE[0]], [mx, QUAY, MOLE[1]], "quay cobbles"),
    box([0, -5, MOLE[1]], [mx, QUAY, MOLE[1] + 0.5], "granite kerb"),
    box([0, -0.5, MOLE[1] + 0.5], [mx, 0.32, MOLE[1] + 0.55], "wet stone"),
    box([-24, -5, MOLE[0] - 2.0], [mx - 4, WALK, MOLE[0]], "harbour wall"),
    box([-24, WALK, MOLE[0] - 2.0], [mx - 5.6, WALK + 0.95, MOLE[0] - 1.55], "harbour wall"),
    box([-24, WALK + 0.95, MOLE[0] - 2.08], [mx - 5.6, WALK + 1.07, MOLE[0] - 1.47], "granite kerb"),
    box([-24, QUAY, MOLE[0]], [-7, WALK + 1.4, MOLE[0] + 0.5], "harbour wall"),
]
mole += stairs([1.0, QUAY, MOLE[0] + 0.65], "+x", 1.3, 12, "granite steps", run=0.3)
mole += stairs([mx - 9.9, QUAY, -35.5], "+x", 1.7, 12, "granite steps", run=0.3)
mole.append(box([4.6, QUAY, MOLE[0]], [5.8, WALK, MOLE[0] + 1.3], "harbour wall"))
objects.append(group("mole", mole))


# ---- the lighthouse: a tower of one shape, iron steps round its core
def lighthouse():
    rise, n, turn = 0.18, 88, 10.0
    inner, top = 1.85, n * rise
    out = [
        cyl(6.4, WALK + 5, [0, (WALK - 5) / 2, 0], "harbour wall"),
        cyl(6.55, 0.14, [0, WALK - 0.07, 0], "granite kerb"),
        {"name": "tower", "type": "difference", "position": [0, WALK, 0], "material": "whitewashed stone", "children": [
            {"type": "cone", "radius": 2.95, "top_radius": 2.2, "height": top - 0.12, "position": r([0, (top - 0.12) / 2, 0], 3)},
            {"type": "cylinder", "radius": inner, "height": top + 2, "position": r([0, top / 2, 0], 3)},
            {"type": "box", "size": [3.4, 4.2, 1.8], "position": [-2.1, 0.8, 0]},
            {"type": "box", "size": [0.5, 1.0, 8], "position": [0, 5.2, 0]},
            {"type": "box", "size": [8, 1.0, 0.5], "position": [0, 10.6, 0]},
        ]},
        cyl(0.24, top + 1.0, [0, WALK + (top + 1.0) / 2, 0], "iron column"),
        # the door's stone surround, in a cut much wider than the door: before
        # a cut the walker feels the uncut wall until it is its own width
        # inside what cuts it, so a door cut to its size stopped whoever came
        # to it a hand off its middle; round the corner of a box it slides
        *[block([1.3, 2.3, 0.45], [-2.35, WALK + 1.15, s * 0.775], "granite kerb") for s in (-1, 1)],
        block([1.3, 0.7, 2.0], [-2.35, WALK + 2.65, 0], "granite kerb"),
    ]
    # each step a plate from the core into the wall; the first beside the door
    steps = []
    for i in range(n):
        a = 150.0 - i * turn
        c, s = math.cos(math.radians(a)), math.sin(math.radians(a))
        mid = (0.1 + inner + 0.08) / 2
        steps.append(block([inner + 0.08 - 0.1, 0.05, 0.46], [mid * c, WALK + (i + 1) * rise - 0.025, mid * s], "iron steps", [0, -a, 0]))
    out += steps
    for a, h in ((205, 3.1), (20, 9.0)):
        c, sn = math.cos(math.radians(a)), math.sin(math.radians(a))
        out += [ball(0.075, [1.72 * c, WALK + h, 1.72 * sn], "room light"), cyl(0.1, 0.03, [1.74 * c, WALK + h + 0.12, 1.74 * sn], "black iron"), cyl(0.09, 0.03, [1.74 * c, WALK + h - 0.1, 1.74 * sn], "black iron")]
    # the lantern's floor, open over the last of the steps, and its gallery
    end = 150.0 - (n - 1) * turn - turn / 2
    y = WALK + top
    # (the walker feels a difference as no farther than it is deep in what
    # cuts it: a cutter little taller than the plate held it up in the air
    # over the hole, and two that met in the middle of the way stopped it
    # there. So: much taller, and one convex piece, the 150 degrees between
    # two half planes)
    def half(a):  # what lies to one side of the line at the angle a: its middle at a
        m = math.radians(a)
        return {"type": "box", "size": [8, 5, 8], "position": r([4 * math.cos(m), 0, 4 * math.sin(m)], 3), "rotation": r([0, -a, 0], 2)}
    out.append({"name": "gallery", "type": "difference", "position": r([0, y - 0.07, 0], 3), "material": "iron deck", "children": [
        {"type": "cylinder", "radius": 3.4, "height": 0.14},
        {"type": "intersection", "children": [{"type": "cylinder", "radius": inner, "height": 5}, half(end + 90), half(end + 60)]}]})
    for k in range(8):
        a = math.radians(k * 45 + 22.5)
        out.append(cyl(0.05, 2.5, [2.1 * math.cos(a), y + 1.25, 2.1 * math.sin(a)], "red iron"))
    for k in range(16):
        a = math.radians(k * 22.5)
        out.append(cyl(0.022, 1.05, [3.28 * math.cos(a), y + 0.52, 3.28 * math.sin(a)], "red iron"))
    for h, t in ((1.05, 0.035), (0.55, 0.018)):
        out.append({"type": "torus", "radius": 3.28, "thickness": t, "position": r([0, y + h, 0], 3), "material": "red iron"})
    out += [
        {"type": "cone", "radius": 2.5, "top_radius": 0.25, "height": 1.5, "position": r([0, y + 3.25, 0], 3), "material": "red iron"},
        ball(0.3, [0, y + 4.15, 0], "red iron"),
        cyl(0.03, 1.2, [0, y + 4.9, 0], "red iron"),
        ball(0.36, [0, y + 1.6, 0], "beacon"),
    ]
    return group("lighthouse", out, [LIGHT[0], 0, LIGHT[1]])


objects.append(lighthouse())


# ---- the houses: exact boxes; a gable is a box on its edge, its lower half
# in the wall it stands on
def window(x, y, z, w, h, lit, shutters=None):
    out = [block([0.12, h + 0.2, w + 0.2], [x + 0.02, y, z], "window frame"),
           block([0.1, h, w], [x + 0.1 * (lit == "lamp") + 0.06, y, z], "lamplit panes" if lit == "lamp" else "lit panes" if lit else "dark panes"),
           block([0.24, 0.07, w + 0.34], [x + 0.08, y - h / 2 - 0.12, z], "granite kerb")]
    if shutters:
        out += [block([0.06, h + 0.1, w * 0.5], [x + 0.05, y, z + s * (w * 0.75 + 0.12)], shutters) for s in (-1, 1)]
    return out


def faced_z(kids, x, z):
    """What was built on a front at x 0 facing +x, about z 0, moved onto one that faces +z."""
    for k in kids:
        (a, b, c), (px, py, pz) = k["size"], k["position"]
        k["size"], k["position"] = [c, b, a], r([x - pz, py, z + px], 3)
    return kids


def house(name, z1, width, height, mat, roof, storeys, bays, lit, door_at=None, door="green door", shutters=None, beams=None, depth=9.0, front=FRONT, base=QUAY, steps=False, side=()):
    """A house whose front spans z1 - width .. z1, its gable to the quay."""
    z = z1 - width / 2
    mid = front - depth / 2
    top = base + height
    a = width / math.sqrt(2)
    kids = [box([front - depth, base - 1, z1 - width], [front, top, z1], mat),
            block([depth, a, a], [mid, top, z], mat, [45, 0, 0]),
            box([front - depth, base - 1, z1 - width - 0.03], [front + 0.06, base + 0.55, z1 + 0.03], "harbour wall")]
    # the roof's two slabs, a little over the walls, and the ridge
    slab = a + 0.42
    for s in (-1, 1):
        off = (slab / 2 - 0.05) / math.sqrt(2)
        kids.append(block([depth + 0.6, 0.16, slab], [mid, top + width / 2 - off + 0.1, z + s * off], roof, [s * 45, 0, 0]))
    kids.append(block([depth + 0.66, 0.2, 0.2], [mid, top + width / 2 + 0.14, z], roof, [45, 0, 0]))
    if steps:  # the gable goes up in steps in front of the roof
        n = 5
        for i in range(n):
            w = width * (1 - i / n) + 0.1
            kids.append(box([front - 0.35, top + i * width / 2 / n - 0.1, z - w / 2], [front + 0.05, top + (i + 1) * width / 2 / n + 0.35, z + w / 2], mat))
    sh = height / storeys
    for f in range(storeys):
        for b in range(bays):
            wz = z + (b - (bays - 1) / 2) * width / bays * 0.92
            if f == 0 and door_at == b:
                kids += [block([0.14, 2.3, 1.2], [front + 0.02, base + 1.15, wz], "window frame"),
                         block([0.12, 2.1, 0.98], [front + 0.07, base + 1.06, wz], door),
                         block([0.7, 0.17, 1.5], [front + 0.35, base + 0.085, wz], "granite steps")]
                continue
            kids += window(front, base + f * sh + sh * 0.56, wz, 0.95, 1.25, ("lamp" if f == 0 else True) if (f, b) in lit else False, shutters)
    kids += window(front, top + width * 0.17, z, 0.7, 0.9, (storeys, 0) in lit)
    for (sx, f, on) in side:  # windows round the corner, toward the terrace
        kids += faced_z(window(0, base + f * sh + sh * 0.56, 0, 0.95, 1.25, on, shutters), sx, z1)
    if beams:
        for f in range(1, storeys + 1):
            kids.append(block([0.1, 0.2, width], [front + 0.02, base + f * sh, z], beams))
        for b in range(bays + 1):
            kids.append(block([0.09, height - sh, 0.17], [front + 0.02, base + sh + (height - sh) / 2, z + (b - bays / 2) * (width - 0.17) / bays], beams))
    return kids, (mid, top, z)


def chimney(x, y, z, h=1.6):
    return [block([0.8, h, 0.6], [x, y + h / 2, z], "chimney brick"), block([0.95, 0.12, 0.75], [x, y + h, z], "granite kerb"), cyl(0.12, 0.4, [x, y + h + 0.25, z], "clay pot")]


def add_house(name, *a, chim=0.3, **kw):
    kids, (mid, top, z) = house(name, *a, **kw)
    w = a[1]
    if chim is not None:
        kids += chimney(mid + 1.5, top + w / 2 - abs(chim) * w - 0.5, z + chim * w, 0.5 + abs(chim) * w + 0.9)
    objects.append(group(name, kids))


# above the stair, then along the quay (the tavern stands between the first two)
add_house("gatehouse", 21.6, 7.2, 5.0, "ochre plaster", "red tiles", 2, 2, {(0, 1), (1, 0)}, door_at=0, base=TERRACE, depth=8, shutters="green door", chim=-0.3)
add_house("red house", 6.2, 5.6, 5.4, "red boards", "slate roof", 2, 2, {(0, 0), (1, 1)}, door_at=1, door="white door", side=((-9.2, 1, True), (-12.6, 1, False)))
add_house("grey house", -8.6, 5.0, 6.4, "grey plaster", "red tiles", 2, 2, {(1, 0), (2, 0)}, door_at=0, door="red door", front=FRONT - 0.3, shutters="blue shutter")
add_house("white house", -13.7, 6.0, 5.2, "white plaster", "slate roof", 2, 3, {(0, 2), (1, 1)}, door_at=1, door="blue shutter", beams="tarred beam", chim=0.28)
add_house("ochre house", -21.6, 5.2, 7.0, "ochre plaster", "slate roof", 3, 2, {(0, 0), (1, 1), (2, 0)}, door_at=1, front=FRONT + 0.2, shutters="green door", steps=True)
add_house("blue house", -26.9, 5.8, 5.4, "blue boards", "red tiles", 2, 2, {(1, 0), (1, 1), (2, 0)}, door_at=0, door="white door", chim=-0.28)


# ---- lamps: few that light their surroundings, each with a short reach
def lamp(x, y, z, side=1, post=3.0):
    """A quay lamp: a post, an arm toward `side` x and a lantern under it
    (whose cap and base cast no shadow: they would keep its light in)."""
    return {"name": "quay lamp", "type": "union", "position": r([x, y, z], 3), "locked": True, "children": [
        {"type": "cylinder", "radius": 0.055, "height": post, "position": r([0, post / 2, 0]), "material": "black iron"},
        {"type": "cylinder", "radius": 0.11, "height": 0.35, "position": [0, 0.17, 0], "material": "black iron"},
        {"type": "box", "size": [0.7, 0.05, 0.05], "position": r([side * 0.3, post - 0.08, 0]), "material": "black iron"},
        {"type": "cone", "radius": 0.2, "top_radius": 0.05, "height": 0.16, "position": r([side * 0.58, post - 0.2, 0]), "material": "black iron", "shadow": False},
        {"type": "box", "size": [0.2, 0.28, 0.2], "position": r([side * 0.58, post - 0.42, 0]), "material": "lamplight"},
        {"type": "box", "size": [0.24, 0.04, 0.24], "position": r([side * 0.58, post - 0.58, 0]), "material": "black iron", "shadow": False},
    ]}


for z in (6.9, -9.4, -22.6):
    objects.append(lamp(-0.9, QUAY, z, -1))
objects.append(lamp(14, QUAY, MOLE[1] + 0.1 - 0.4, 1))
objects.append(lamp(27, QUAY, MOLE[1] + 0.1 - 0.4, 1))


# ---- the tavern: hollow, two floors, the stair along its north wall
F0 = QUAY + RISE                 # its floor
F1 = F0 + 18 * RISE * 0.98       # the floor above
RISE_IN = (F1 - F0) / 18
EAVES = F1 + 2.55
X0, X1 = -14.6, FRONT            # its back and its front
Z0, Z1 = -8.4, 0.4


def tavern():
    t, s = 0.35, 0.3             # its walls' thickness: front and back, sides
    ix0, ix1, iz0, iz1 = X0 + t, X1 - t, Z0 + s, Z1 - s
    zm = (Z0 + Z1) / 2
    door, wins = (-2.1, -1.0), [(-4.75, -3.35), (-7.3, -5.9)]
    out = [box([X0, QUAY - 1, Z0], [X1, F0, Z1], "tavern flagstones"), box([X1, QUAY, -2.4], [X1 + 0.45, F0, -0.7], "granite steps")]
    front = [(*door, F0, F0 + 2.15)] + [(a, b, F0 + 0.9, F0 + 2.15) for a, b in wins]
    out += wall("x", X1 - t, t, Z0, Z1, F0, F1 - 0.25, "tavern plaster", front)
    upper = [(-7.35, -6.25, F1 + 0.8, F1 + 1.95), (-4.55, -3.45, F1, F1 + 2.1), (-1.75, -0.65, F1 + 0.8, F1 + 1.95)]
    out += wall("x", X1 - t, t, Z0, Z1, F1 - 0.25, EAVES + 0.15, "tavern plaster", upper)
    out += wall("x", X0, t, Z0, Z1, F0, EAVES + 0.15, "tavern plaster")
    out += wall("z", Z0, s, ix0, ix1, F0, EAVES + 0.15, "tavern plaster")
    out += wall("z", Z1 - s, s, ix0, ix1, F0, EAVES + 0.15, "tavern plaster")
    # the floor above, open over the stair, its beams, and the ceiling
    sx, sw, run = -8.5, 1.0, 0.27
    top_x = sx - 18 * run
    open_x = -9.55
    f = ("oak floorboards", "z")
    out += [boards([ix0, F1 - 0.25, iz0], [top_x, F1, iz1], *f), boards([top_x, F1 - 0.25, iz0 + sw], [ix1, F1, iz1], *f), boards([open_x, F1 - 0.25, iz0], [ix1, F1, iz0 + sw], *f)]
    out += [box([x, F1 - 0.43, iz0 + sw], [x + 0.18, F1 - 0.25, iz1], "tarred beam") for x in (-13.0, -11.7, -10.4, -9.1)]
    out.append(box([ix0, EAVES, iz0], [ix1, EAVES + 0.12, iz1], "tavern plaster"))
    out += [box([x, EAVES - 0.18, iz0], [x + 0.18, EAVES, iz1], "tarred beam") for x in (-12.6, -10.7, -8.8)]
    out += stairs([sx, F0, iz0 + sw / 2], "-x", sw, 18, "oak stairs", run=run, rise=RISE_IN)
    # the rail round the stair's head
    ry = F1 + 0.95
    out += [box([top_x + 0.9, ry, iz0 + sw], [open_x + 0.06, ry + 0.07, iz0 + sw + 0.07], "oak rail"), box([open_x, ry, iz0], [open_x + 0.07, ry + 0.07, iz0 + sw + 0.07], "oak rail")]
    out += [box([x, F1, iz0 + sw + 0.01], [x + 0.05, ry, iz0 + sw + 0.06], "oak rail") for x in (top_x + 0.9, top_x + 1.65, top_x + 2.4, top_x + 3.1, open_x)]
    # frames round its openings, and the bars of the windows
    for (a, b, lo, hi) in front + upper:
        tall = lo in (F0, F1)
        for x in (X1 - 0.03,):
            out += [box([x, lo - (0 if tall else 0.1), a - 0.1], [x + 0.09, hi + 0.12, a], "tarred beam"), box([x, lo - (0 if tall else 0.1), b], [x + 0.09, hi + 0.12, b + 0.1], "tarred beam"),
                    box([x, hi, a - 0.1], [x + 0.11, hi + 0.14, b + 0.1], "tarred beam")]
        if not tall:
            out.append(box([X1 - 0.04, lo - 0.1, a - 0.14], [X1 + 0.14, lo, b + 0.14], "granite kerb"))
            zc = (a + b) / 2
            out += [box([X1 - 0.2, lo, zc - 0.025], [X1 - 0.15, hi, zc + 0.025], "window frame"), box([X1 - 0.2, (lo + hi) / 2 - 0.02, a], [X1 - 0.15, (lo + hi) / 2 + 0.02, b], "window frame")]
    # the doors, standing open
    out.append(boards([X1 - t - 1.0, F0 + 0.01, door[0] - 0.08], [X1 - t, F0 + 2.1, door[0] - 0.02], "oak door", "x"))
    out.append(box([X1 - t - 1.0, F1 + 0.01, -4.62], [X1 - t, F1 + 2.05, -4.56], "green door"))
    # the balcony
    bz0, bz1, bx = -6.3, -1.7, X1 + 1.55
    out.append(boards([X1, F1 - 0.16, bz0], [bx, F1 - 0.01, bz1], "oak deck", "z"))
    out += [box([X1 + 0.02, F1 - 0.3, z], [bx - 0.1, F1 - 0.16, z + 0.14], "tarred beam") for z in (bz0 + 0.1, zm - 0.07, bz1 - 0.24)]
    out += [block([0.12, 1.5, 0.12], [X1 + 0.55, F1 - 0.8, z], "tarred beam", [0, 0, -45]) for z in (bz0 + 0.17, bz1 - 0.17)]
    out += [box([bx - 0.09, F1 + 0.92, bz0], [bx, F1 + 1.0, bz1], "oak rail"), box([X1, F1 + 0.92, bz0], [bx, F1 + 1.0, bz0 + 0.09], "oak rail"), box([X1, F1 + 0.92, bz1 - 0.09], [bx, F1 + 1.0, bz1], "oak rail")]
    n = 12
    out += [box([bx - 0.07, F1 - 0.05, z], [bx - 0.02, F1 + 0.93, z + 0.05], "oak rail") for z in (bz0 + 0.02 + i * (bz1 - bz0 - 0.09) / n for i in range(n + 1))]
    out += [box([x, F1 - 0.05, z], [x + 0.05, F1 + 0.93, z + 0.05], "oak rail") for x in (X1 + 0.35, X1 + 0.75, X1 + 1.12) for z in (bz0 + 0.02, bz1 - 0.07)]
    # the roof, its front gable going up in steps
    w, depth, mid = Z1 - Z0, X1 - X0, (X0 + X1) / 2
    top = EAVES + 0.15
    slab = w / math.sqrt(2) + 0.4
    off = (slab / 2 - 0.05) / math.sqrt(2)
    out += [block([depth - 0.3, 0.18, slab], [mid - 0.25, top + w / 2 - off + 0.12, zm + k * off], "red tiles", [k * 45, 0, 0]) for k in (-1, 1)]
    n = 7
    for x in (X1 - t, X0):
        for i in range(n):
            half = w / 2 * (1 - i / n) + 0.05
            out.append(box([x - 0.02, top + i * w / 2 / n, zm - half], [x + t + 0.02, top + (i + 1) * w / 2 / n + 0.42, zm + half], "tavern plaster"))
            out.append(box([x - 0.06, top + (i + 1) * w / 2 / n + 0.42, zm - half - 0.04], [x + t + 0.06, top + (i + 1) * w / 2 / n + 0.5, zm + half + 0.04], "granite kerb"))
    # a round window's light in the gable
    out += window(X1, top + 1.5, zm, 0.8, 1.0, True)
    # the fireplace on the back wall, and its chimney through the room above
    fz = -3.7
    hx = ix0 + 0.85
    out += [box([ix0, F0, fz - 1.25], [hx, F0 + 1.15, fz - 0.7], "chimney brick"), box([ix0, F0, fz + 0.7], [hx, F0 + 1.15, fz + 1.25], "chimney brick"),
            box([ix0, F0 + 1.15, fz - 1.3], [hx + 0.08, F0 + 1.4, fz + 1.3], "tarred beam"), box([ix0, F0 + 1.4, fz - 1.1], [hx - 0.1, F1 - 0.25, fz + 1.1], "chimney brick"),
            box([ix0, F0, fz - 0.7], [ix0 + 0.12, F0 + 1.15, fz + 0.7], "soot"), box([ix0, F0, fz - 1.3], [hx + 0.35, F0 + 0.06, fz + 1.3], "hearthstone"),
            box([ix0, F1, fz - 0.8], [ix0 + 0.6, EAVES, fz + 0.8], "chimney brick")]
    out += chimney(ix0 + 0.4, top + w / 2 - 1.2, fz, 2.4)
    return group("tavern", out)


objects.append(tavern())


def tongue(p, h, w, tilt):
    return {"type": "cone", "radius": w, "top_radius": 0.0, "height": h, "position": r(p, 3), "rotation": tilt, "material": "fire" if h > 0.6 else "fire's edge"}


FIRE = [X0 + 0.35 + 0.5, F0 + 0.06, -3.7]
objects.append(group("hearth fire", [
    tongue([0, 0.42, 0], 0.62, 0.17, [4, 0, 3]), tongue([0.05, 0.33, 0.17], 0.45, 0.12, [14, 0, -5]), tongue([-0.02, 0.35, -0.18], 0.48, 0.12, [-13, 0, 4]),
    cyl(0.07, 0.8, [0.05, 0.1, 0], "charred log", [84, 0, 0]), cyl(0.06, 0.72, [-0.1, 0.09, 0.02], "charred log", [96, 12, 0]), cyl(0.055, 0.6, [0, 0.2, 0.02], "charred log", [90, 50, 0]),
    cyl(0.3, 0.04, [0, 0.02, 0], "ember bed"),
], FIRE))

# what stands fixed in it: the bar and its shelves, a bed, lamps
bar = [
    boards([-13.3, F0, -1.95], [-10.0, F0 + 1.0, -1.55], "oak panels", "x"), box([-13.4, F0 + 1.0, -2.05], [-9.9, F0 + 1.07, -1.42], "oak rail"),
    boards([-13.7, F0, -0.18], [-10.0, F0 + 0.8, 0.1], "oak panels", "x"),
]
bar += [box([-13.7, y, -0.2], [-10.0, y + 0.04, 0.1], "oak rail") for y in (F0 + 0.8, F0 + 1.25, F0 + 1.7, F0 + 2.1)]
bar += [box([x, F0 + 0.8, -0.2], [x + 0.05, F0 + 2.14, 0.1], "oak rail") for x in (-13.7, -11.87, -10.05)]
objects.append(group("bar", bar))
objects.append(group("upstairs", [
    box([-10.6, F1, -1.0], [-8.4, F1 + 0.35, 0.05], "oak panels"), {"type": "box", "size": [2.05, 0.2, 0.95], "rounding": 0.07, "position": r([-9.5, F1 + 0.44, -0.47], 3), "material": "wool blanket"},
    {"type": "box", "size": [0.4, 0.14, 0.7], "rounding": 0.06, "position": r([-10.25, F1 + 0.58, -0.47], 3), "material": "linen"}, box([-10.72, F1, -1.03], [-10.6, F1 + 1.0, 0.08], "oak panels"),
    box([-12.6, F1 + 0.005, -5.4], [-9.4, F1 + 0.02, -3.0], "wool rug"),
    boards([-13.7, F1, -1.4], [-13.1, F1 + 1.9, 0.05], "oak panels", "z"),
]))


def hanging_lamp(x, y, z, drop, light="room light"):
    return {"name": "hanging lamp", "type": "union", "position": r([x, y, z], 3), "locked": True, "children": [
        {"type": "cylinder", "radius": 0.012, "height": drop, "position": r([0, drop / 2, 0]), "material": "black iron", "shadow": False},
        {"type": "cone", "radius": 0.24, "top_radius": 0.06, "height": 0.15, "position": [0, 0.04, 0], "material": "black iron", "shadow": False},
        {"type": "sphere", "radius": 0.075, "position": [0, -0.06, 0], "material": light}]}


# (one over the table, a candle at the bar; the one upstairs reaches its own
# floor and no farther: every lamp that reaches a room costs it a ray a pixel,
# walls or no walls)
objects += [hanging_lamp(-10.3, F0 + 2.0, -5.3, 0.6), hanging_lamp(-10.6, F1 + 1.95, -4.0, 0.42, "bedroom light")]


# ---- the jetty and the boats
def hull(name, half=4.0, beam=1.35, deck=-0.33, paint="red hull"):
    d = (half * half - beam * beam) / (2 * beam)
    rad = d + beam

    def lens(less, lo, hi):
        return {"type": "intersection", "children": [{"type": "sphere", "radius": r(rad - less, 3), "position": r([-d, 0, 0], 3)}, {"type": "sphere", "radius": r(rad - less, 3), "position": r([d, 0, 0], 3)},
                {"type": "box", "size": r([2 * beam, hi - lo, 2 * half], 3), "position": r([0, (lo + hi) / 2, 0], 3)}]}
    return [{"name": name, "type": "difference", "material": paint, "children": [
        lens(0, -1.1, 1.0), {"type": "cylinder", "radius": 14, "height": 4 * beam, "position": [0, 14, 0], "rotation": [0, 0, 90]},
        lens(0.13, deck, 1.2)]}, {"name": "deck", "material": "boat deck", **lens(0.16, deck - 0.1, deck + 0.035)}]


def capsule(a, b, radius, mat):
    return {"type": "capsule", "a": r(list(a), 3), "b": r(list(b), 3), "radius": radius, "material": mat}


def boat(name, pos, rot, paint, cabin=True, mast=5.6, sail="tan sail", light=False):
    """A fishing boat, bow to its -z, its gunwale 0.75 over the water."""
    k = hull("hull", paint=paint)
    if cabin:
        k += [box([-0.6, -0.33, 1.0], [0.6, 1.35, 2.3], "white door"), box([-0.72, 1.35, 0.82], [0.72, 1.43, 2.42], paint),
              box([-0.4, 0.6, 0.97], [0.4, 1.1, 1.0], "lit panes" if light else "dark panes"), box([-0.63, 0.6, 1.35], [0.63, 1.1, 1.95], "dark panes")]
    k += [cyl(0.075, mast, [0, mast / 2 - 0.33, -0.7], "pine mast"), capsule([0, 1.55, -0.62], [0, 2.0, 2.6], 0.045, "pine mast"), capsule([0, 1.72, -0.45], [0, 2.12, 2.3], 0.11, sail)]
    top = mast - 0.45
    k += [capsule([0, top, -0.7], e, 0.011, "tarred rope") for e in ([0, 0.55, -3.8], [0, 0.5, 3.6], [1.2, 0.05, -0.3], [-1.2, 0.05, -0.3])]
    k += [box([-0.28, -0.33, -2.5], [0.28, 0.0, -1.95], "crate boards")]
    return group(name, k, pos, rot)


JZ = -25.6
jetty = [boards([0, QUAY - 0.34, JZ - 1.0], [13, QUAY - 0.2, JZ + 1.0], "jetty planks", "x"), box([0, QUAY - 0.5, JZ - 1.02], [13.05, QUAY - 0.34, JZ - 0.86], "tarred beam"), box([0, QUAY - 0.5, JZ + 0.86], [13.05, QUAY - 0.34, JZ + 1.02], "tarred beam")]
jetty += [cyl(0.13, 5.6, [x, QUAY - 0.2 + h - 2.8, JZ + s * 1.1], "mooring post") for i, x in enumerate((2.2, 5.6, 9.0, 12.6)) for s, h in ((-1, 0.7), (1, 0.55 + 0.2 * (i % 2)))]
objects.append(group("jetty", jetty))
objects.append(lamp(12.5, QUAY - 0.2, JZ - 0.7, -1, 2.4))
objects += [
    boat("fishing boat Marie", [1.75, 0.75, -5.2], [0, 4, 0], "red hull", light=True),
    boat("fishing boat Anna", [6.7, 0.72, JZ + 2.55], [0, -92, 0], "blue hull", mast=6.2, sail="cream sail"),
    boat("fishing boat Tern", [7.6, 0.75, JZ - 2.6], [0, 88, 0], "green hull", mast=5.4),
    boat("sloop at anchor", [21, 0.72, -17], [0, 32, 0], "white hull", cabin=False, mast=7.4, sail="cream sail"),
]


# ---- loose things: resting as they stand, all to be shoved, rolled and shot
def crate(x, y, z, s=0.7, turn=0, mass=24):
    """A crate standing on y."""
    e, h = s * 0.1, s * 0.45
    return {"name": "crate", "type": "union", "position": r([x, y + s / 2, z], 3), "rotation": [0, turn, 0], "mass": mass, "material": "crate frame", "children": [
        {"type": "box", "size": r([s * 0.94] * 3, 3), "material": "crate boards"},
        {"type": "mirror", "axes": "xyz", "child": {"type": "union", "children": [
            {"type": "box", "size": r([s, e, e], 3), "position": r([0, h, h], 3)}, {"type": "box", "size": r([e, s, e], 3), "position": r([h, 0, h], 3)}, {"type": "box", "size": r([e, e, s], 3), "position": r([h, h, 0], 3)}]}}]}


BARREL = 0.35


def barrel(x, y, z, rot=None, mass=26):
    """A barrel standing on y, or lying there (rot)."""
    return {"name": "barrel", "type": "mirror", "axes": "y", "position": r([x, y + (BARREL if rot else 0.46), z], 3), **({"rotation": rot} if rot else {}), "mass": mass, "material": "barrel oak", "child": {"type": "union", "children": [
        {"type": "cylinder", "radius": 0.338, "height": 0.4}, {"type": "cone", "radius": 0.338, "top_radius": 0.27, "height": 0.26, "position": [0, 0.33, 0]},
        {"type": "cylinder", "radius": BARREL, "height": 0.05, "position": [0, 0.17, 0], "material": "hoop iron"}, {"type": "cylinder", "radius": 0.292, "height": 0.045, "position": [0, 0.41, 0], "material": "hoop iron"}]}}


def cylinders(name, parts, pos, mass, rot=None, **kw):
    """Something turned on a lathe: (radius below, above, height, from where,
    material); of three parts, the last twice or thrice where it has fewer
    (all of them one kind of shape, see parted())."""
    parts = parts + [parts[-1]] * (3 - len(parts))
    return {"name": name, "type": "union", "position": r(pos, 3), "mass": mass, **({"rotation": rot} if rot else {}), **kw, "children": [
        {"type": "cone", "radius": a, "top_radius": b, "height": r(h, 4), "position": r([0, y + h / 2, 0], 4), "material": m} for a, b, h, y, m in parts]}


def stool(x, z, y=F0):
    return {"name": "stool", "type": "union", "position": r([x, y, z], 3), "mass": 5, "material": "oak stool", "children": [
        {"type": "cylinder", "radius": 0.18, "height": 0.05, "position": [0, 0.435, 0]}] + [
        {"type": "capsule", "a": r([0.17 * math.cos(a), 0.02, 0.17 * math.sin(a)], 3), "b": r([0.09 * math.cos(a), 0.42, 0.09 * math.sin(a)], 3), "radius": 0.02} for a in (0.3, 0.3 + math.tau / 3, 0.3 + 2 * math.tau / 3)]}


def table(name, x, z, w, d, h, mass, y=F0, mat="oak table"):
    """A table (or a bench): a top and four legs."""
    return {"name": name, "type": "union", "position": r([x, y, z], 3), "mass": mass, "material": mat, "children": [
        {"type": "box", "size": [w, 0.06, d], "position": r([0, h - 0.03, 0], 3)},
        {"type": "mirror", "axes": "xz", "child": {"type": "box", "size": [0.08, r(h - 0.05, 3), 0.08], "position": r([w / 2 - 0.12, (h - 0.05) / 2, d / 2 - 0.08], 3)}}]}


def bottle(x, y, z, glass):
    return cylinders("bottle", [(0.04, 0.04, 0.19, 0, glass), (0.04, 0.014, 0.05, 0.19, glass), (0.014, 0.014, 0.07, 0.24, glass)], [x, y, z], 0.9)


def mug(x, y, z):
    return cylinders("tin mug", [(0.042, 0.045, 0.1, 0, "tin")], [x, y, z], 0.25)


def candle(x, y, z):
    return cylinders("candle", [(0.06, 0.06, 0.015, 0, "brass"), (0.018, 0.018, 0.14, 0.015, "candle wax"), (0.012, 0.001, 0.045, 0.16, "candlelight")], [x, y, z], 0.4)


# (barrels lying three, two and one, as they came to rest when dropped: drawn
# up exactly they rolled a hand's breadth at the first touch)
PILE = [
    ([-3.001, 1.088, -20.229], [85.6, -2.9, 0.0]),
    ([-2.264, 1.088, -20.229], [86.3, -1.1, -6.5]),
    ([-1.456, 1.099, -20.229], [84.2, 0.2, -22.0]),
    ([-2.627, 1.677, -20.274], [87.5, 2.6, -3.4]),
    ([-1.861, 1.648, -20.279], [82.6, 2.8, 34.9]),
    ([-2.227, 2.230, -20.337], [81.4, -0.4, -21.4])
]
loose = [
    # crates and barrels by the stair, in the way of nobody
    crate(-6.2, QUAY, 1.35, 0.8, 4, 34), crate(-6.15, QUAY + 0.8, 1.3, 0.6, -14, 16), crate(-5.3, QUAY, 1.5, 0.6, 21, 16), barrel(-6.3, QUAY, 2.5),
    # on the quay between the boat and the houses
    crate(-1.35, QUAY, -4.3, 0.7, 8), crate(-1.3, QUAY, -5.3, 0.7, -5), crate(-1.33, QUAY + 0.7, -4.8, 0.7, 3), barrel(-1.4, QUAY, -6.4), barrel(-2.15, QUAY, -6.1),
    # a shot at these sends them over the edge
    *[{**barrel(0, 0, 0), "position": p, "rotation": q} for p, q in PILE],
    # a wall of crates on the mole
    *[crate(9.0 + 0.72 * i, QUAY, -36.9, 0.7, 0, 18) for i in range(4)], *[crate(9.36 + 0.72 * i, QUAY + 0.7, -36.9, 0.7, 0, 18) for i in range(3)], *[crate(9.72 + 0.72 * i, QUAY + 1.4, -36.9, 0.7, 0, 18) for i in range(2)],
    # the tavern's
    table("oak table", -10.65, -5.3, 2.3, 0.85, 0.75, 38), table("bench", -10.65, -4.62, 2.0, 0.28, 0.45, 12, mat="oak bench"), table("bench", -10.65, -5.98, 2.0, 0.28, 0.45, 12, mat="oak bench"),
    stool(-12.3, -2.75), stool(-12.35, -4.7), stool(-10.6, -2.45), stool(-11.6, -2.5), table("small table", -7.85, -4.1, 0.65, 0.65, 0.72, 12), stool(-7.85, -3.3),
    candle(-7.9, F0 + 0.72, -4.1), mug(-7.7, F0 + 0.72, -3.95), candle(-10.3, F0 + 0.75, -5.3), mug(-9.7, F0 + 0.75, -5.15), mug(-10.85, F0 + 0.75, -5.5), mug(-9.9, F0 + 0.75, -5.52), bottle(-10.6, F0 + 0.75, -5.2, "green bottle"),
    cylinders("plate", [(0.07, 0.12, 0.02, 0, "clay plate")], [-11.0, F0 + 0.75, -5.12], 0.5),
    bottle(-10.35, F0 + 1.07, -1.7, "brown bottle"), mug(-10.7, F0 + 1.07, -1.75), candle(-11.6, F0 + 1.07, -1.72), mug(-12.6, F0 + 1.07, -1.7), mug(-12.45, F0 + 1.07, -1.8),
]
for shelf in (0.84, 1.29, 1.74):
    x = -13.45
    while x < -10.2:
        if abs(x + 11.85) > 0.1 and R.random() < 0.55:
            kind = R.random()
            y = F0 + shelf
            loose.append({"shadow": False} | (bottle(x, y, -0.05, R.choice(["green bottle", "brown bottle", "blue bottle"])) if kind < 0.7 else cylinders("jug", [(0.06, 0.08, 0.1, 0, "glazed clay"), (0.08, 0.045, 0.08, 0.1, "glazed clay")], [x, y, -0.05], 1.2)))
        x += 0.24
loose += [
    # a hand cart with a crate on it, its handles on the ground toward the stair
    {"name": "hand cart", "type": "union", "position": [-4.395, 0.722, -9.590], "rotation": [-2.4, 24.1, 0.1], "mass": 34, "friction": 0.18, "material": "cart wood", "children": [
        {"type": "box", "size": [0.95, 0.07, 1.6], "position": [0, 0.62, 0]},
        {"type": "mirror", "axes": "x", "child": {"type": "union", "children": [
            {"type": "box", "size": [0.05, 0.3, 1.6], "position": [0.47, 0.78, 0]},
            {"type": "torus", "radius": 0.44, "thickness": 0.045, "position": [0.62, 0.485, 0], "rotation": [0, 0, 90]},
            {"type": "box", "size": [0.04, 0.86, 0.06], "position": [0.62, 0.485, 0]}, {"type": "box", "size": [0.04, 0.06, 0.86], "position": [0.62, 0.485, 0]},
            {"type": "capsule", "a": [0.4, 0.62, 0.8], "b": [0.36, 0.66, 1.75], "radius": 0.028}, {"type": "box", "size": [0.06, 0.6, 0.06], "position": [0.38, 0.3, 0.7]}]}},
        {"type": "cylinder", "radius": 0.035, "height": 1.3, "position": [0, 0.485, 0], "rotation": [0, 0, 90], "material": "hoop iron"}]},
]
# a rowing boat hauled out by the steps: shoved over the edge, it floats
loose.append({"name": "rowing boat", "type": "union", "position": r([-2.4, QUAY + 1.1 * 0.42, -15.1], 3), "rotation": [0, 14, 0], "scale": 0.42, "mass": 48, "friction": 0.25, "material": "blue hull", "children": [
    hull("hull", paint="blue hull")[0], block([2.3, 0.1, 0.55], [0, 0.02, 0.4], "oak bench"), block([1.9, 0.1, 0.5], [0, 0.08, 2.2], "oak bench"), block([1.7, 0.1, 0.5], [0, 0.1, -2.1], "oak bench")]})
# coils of rope
for x, y, z in ((-1.2, QUAY, -17.6), (1.2, QUAY - 0.2, JZ + 0.68), (18.5, QUAY, -34.55)):
    loose.append({"name": "coil of rope", "type": "union", "position": r([x, y, z], 3), "mass": 7, "material": "rope", "children": [
        {"type": "torus", "radius": 0.26, "thickness": 0.045, "position": [0, 0.045, 0]}, {"type": "torus", "radius": 0.24, "thickness": 0.045, "position": [0.01, 0.125, 0]}, {"type": "torus", "radius": 0.2, "thickness": 0.045, "position": [-0.01, 0.2, 0.01]}]})
# round shot beside the old gun at the lighthouse's foot
gx, gz = LIGHT[0] + 1.5, LIGHT[1] - 4.6
for i, (dx, dz) in enumerate(((0, 0), (0.2, 0), (0.1, 0.1732), (0.1, 0.0577))):
    loose.append({"name": "round shot", "type": "sphere", "radius": 0.1, "position": r([gx - 1.5 + dx, WALK + 0.1 + (0.1633 if i == 3 else 0), gz + dz], 4), "mass": 16, "material": "rusty iron"})
objects += loose

# ---- what stands fixed out of doors: bollards and moorings, the gun, a sign, a bench
def rope(a, b, sag, mat="tarred rope", radius=0.022):
    """A rope that hangs from a to b, `sag` metres below the straight line."""
    pts = [[a[k] + (b[k] - a[k]) * t - (sag * 4 * t * (1 - t) if k == 1 else 0) for k in range(3)] for t in (0, 0.25, 0.5, 0.75, 1)]
    return {"type": "union", "material": mat, "children": [{"type": "capsule", "a": r(p, 3), "b": r(q, 3), "radius": radius} for p, q in zip(pts, pts[1:])]}


def bollard(x, z, y=QUAY):
    return {"type": "union", "position": r([x, y, z], 3), "material": "black iron", "children": [
        {"type": "cylinder", "radius": 0.13, "height": 0.5, "position": [0, 0.2, 0]}, {"type": "sphere", "radius": 0.17, "position": [0, 0.47, 0]}]}


moor = [bollard(-0.4, z) for z in (-1.6, -8.4, -19.6, -30.5)] + [bollard(x, MOLE[1] + 0.25) for x in (8, 20)]
moor += [rope([-0.4, QUAY + 0.35, -1.6], [1.5, 1.25, -2.2], 0.12), rope([-0.4, QUAY + 0.35, -8.4], [1.9, 1.2, -8.3], 0.14),
         rope([5.6, QUAY + 0.3, JZ + 1.1], [4.4, 1.15, JZ + 2.0], 0.1), rope([9.0, QUAY + 0.3, JZ + 1.1], [10.2, 1.2, JZ + 2.3], 0.1), rope([5.6, QUAY + 0.3, JZ - 1.1], [4.9, 1.2, JZ - 2.2], 0.1)]
objects.append(group("moorings", moor))
objects.append(group("old gun", [
    {"type": "cone", "radius": 0.24, "top_radius": 0.16, "height": 2.0, "position": [0, 0.78, -0.25], "rotation": [-84, 0, 0], "material": "rusty iron"},
    {"type": "sphere", "radius": 0.23, "position": [0, 0.68, 0.76], "material": "rusty iron"}, {"type": "sphere", "radius": 0.08, "position": [0, 0.65, 1.03], "material": "rusty iron"},
    box([-0.42, 0.2, -0.5], [-0.26, 0.74, 0.95], "tarred beam"), box([0.26, 0.2, -0.5], [0.42, 0.74, 0.95], "tarred beam"), box([-0.42, 0.24, -0.1], [0.42, 0.4, 0.1], "tarred beam"),
] + [cyl(0.2, 0.12, [x, 0.2, z], "tarred beam", [0, 0, 90]) for x in (-0.5, 0.5) for z in (-0.3, 0.75)], [gx, WALK, gz], [0, -25, 0]))
# the tavern's sign: a fish on a board
sy, sz = F1 + 0.15, 0.05
objects.append(group("tavern sign", [
    box([X1, sy + 0.62, sz - 0.03], [X1 + 1.15, sy + 0.68, sz + 0.03], "black iron"), {"type": "capsule", "a": [X1, r(sy + 0.15), sz], "b": [X1 + 0.7, r(sy + 0.64), sz], "radius": 0.02, "material": "black iron"},
    box([X1 + 0.28, sy - 0.12, sz - 0.03], [X1 + 1.08, sy + 0.52, sz + 0.03], "sign board"), box([X1 + 0.38, sy + 0.5, sz - 0.01], [X1 + 0.4, sy + 0.64, sz + 0.01], "black iron"), box([X1 + 0.96, sy + 0.5, sz - 0.01], [X1 + 0.98, sy + 0.64, sz + 0.01], "black iron"),
    {"type": "union", "position": r([X1 + 0.65, sy + 0.2, sz], 3), "material": "gilded brass", "children": [{"type": "ellipsoid", "radii": [0.24, 0.1, 0.05]}, {"type": "box", "size": [0.14, 0.14, 0.05], "position": [-0.25, 0, 0], "rotation": [0, 0, 45]}]},
]))
objects.append(group("benches", [
    k for x, z in ((-6.65, -7.0), (-6.95, -16.7)) for k in (box([x - 0.22, QUAY + 0.4, z - 0.8], [x + 0.22, QUAY + 0.46, z + 0.8], "oak bench"), box([x - 0.18, QUAY, z - 0.65], [x + 0.18, QUAY + 0.4, z - 0.57], "oak bench"), box([x - 0.18, QUAY, z + 0.57], [x + 0.18, QUAY + 0.4, z + 0.65], "oak bench"))]))

# ---- small life: gulls, a cat, the desk with the chart, what lies on the bed
def gull(x, y, z, turn):
    return {"name": "gull", "type": "union", "position": r([x, y, z], 3), "rotation": [0, turn, 0], "scale": 1.15, "locked": True, "material": "gull white", "children": [
        {"type": "ellipsoid", "radii": [0.075, 0.08, 0.17], "position": [0, 0.17, 0], "rotation": [-12, 0, 0]}, {"type": "sphere", "radius": 0.052, "position": [0, 0.29, 0.13]},
        {"type": "ellipsoid", "radii": [0.084, 0.05, 0.19], "position": [0, 0.2, -0.05], "rotation": [-8, 0, 0], "material": "gull grey"},
        {"type": "cone", "radius": 0.018, "top_radius": 0.004, "height": 0.08, "position": [0, 0.28, 0.21], "rotation": [96, 0, 0], "material": "gull bill"},
        {"type": "capsule", "a": [0.025, 0, 0.02], "b": [0.025, 0.12, 0.01], "radius": 0.008, "material": "gull bill"}, {"type": "capsule", "a": [-0.025, 0, 0.02], "b": [-0.025, 0.12, 0.01], "radius": 0.008, "material": "gull bill"}]}


objects += [gull(12.6, QUAY + 0.5, JZ + 1.1, 120), gull(9.0, QUAY + 0.5, JZ - 1.1, 40), gull(-0.2, TERRACE + 0.97, 17.2, 70), gull(20.6, WALK + 1.07, MOLE[0] - 1.75, 15), gull(3.1, QUAY + 0.03, -36.3, 200)]
objects.append({"name": "cat", "type": "union", "smooth": 0.05, "position": r([-13.0, F0 + 0.06, -2.72], 3), "rotation": [0, 35, 0], "locked": True, "material": "ginger fur", "children": [
    {"type": "ellipsoid", "radii": [0.21, 0.1, 0.15], "position": [0, 0.09, 0]}, {"type": "sphere", "radius": 0.07, "position": [0.17, 0.11, 0.1]},
    {"type": "cone", "radius": 0.028, "top_radius": 0.004, "height": 0.05, "position": [0.2, 0.185, 0.07]}, {"type": "cone", "radius": 0.028, "top_radius": 0.004, "height": 0.05, "position": [0.15, 0.185, 0.13]},
    {"type": "capsule", "a": [-0.19, 0.05, 0.05], "b": [0.02, 0.04, 0.2], "radius": 0.025}]})
objects += [
    table("desk", -8.35, -2.3, 0.6, 1.1, 0.75, 30, F1), stool(-9.0, -2.3, F1), candle(-8.2, F1 + 0.75, -2.72),
    {"name": "chart", "type": "box", "size": [0.4, 0.004, 0.6], "position": r([-8.4, F1 + 0.753, -2.2], 3), "rotation": [0, 8, 0], "mass": 0.2, "material": "parchment"},
    cylinders("spyglass", [(0.018, 0.018, 0.1, -0.15, "brass"), (0.023, 0.023, 0.099, -0.05, "tarred leather"), (0.028, 0.028, 0.12, 0.05, "brass")], [-8.32, F1 + 0.75 + 0.004 + 0.028, -2.05], 0.6, [90, 30, 0]),
]
objects.append(group("on the bed of the harbour", [
    {"type": "union", "position": [6.2, -3.38, -13.2], "rotation": [6, 38, -9], "children": [box([-0.45, -0.25, -0.28], [0.45, 0.16, 0.28], "sunken oak"), box([-0.47, -0.26, -0.3], [-0.38, 0.18, 0.3], "rusty iron"), box([0.38, -0.26, -0.3], [0.47, 0.18, 0.3], "rusty iron"),
        {"type": "box", "size": [0.9, 0.06, 0.56], "position": [0, 0.36, -0.36], "rotation": [-62, 0, 0], "material": "sunken oak"}, {"type": "ellipsoid", "radii": [0.36, 0.12, 0.22], "position": [0, 0.15, 0], "material": "sunken gold"}]},
    {"type": "union", "position": [12.5, -3.45, -10.5], "rotation": [78, 25, 0], "material": "rusty iron", "children": [{"type": "capsule", "a": [0, -0.8, 0], "b": [0, 1.0, 0], "radius": 0.07}, {"type": "torus", "radius": 0.16, "thickness": 0.035, "position": [0, 1.15, 0], "rotation": [90, 0, 0]},
        {"type": "capsule", "a": [0, -0.8, 0], "b": [0.65, -0.35, 0], "radius": 0.07}, {"type": "capsule", "a": [0, -0.8, 0], "b": [-0.65, -0.35, 0], "radius": 0.07}, {"type": "capsule", "a": [0, 0.8, -0.5], "b": [0, 0.8, 0.5], "radius": 0.05}]},
] + [{"type": "ellipsoid", "radii": r([s, s * 0.6, s * 0.8], 3), "position": r([x, -3.65, z], 3), "rotation": [0, turn, 0], "material": "wet stone"} for s, x, z, turn in ((0.6, 4.8, -9.0, 20), (0.35, 5.6, -11.6, 70), (0.8, 13.5, -14.0, 0), (0.45, 9.6, -7.8, 45), (0.5, 3.6, -20.2, 80))]))

# the alley between the white house and the ochre one: washing over it, a lamp at its end
az = -20.65
wash = [rope([FRONT - 1.0, 5.3, az + 1.0], [FRONT - 3.4, 5.3, az - 1.0], 0.12)] + [
    block([0.6, h, 0.02], [FRONT - 1.0 - 2.4 * t, 5.26 - h / 2 - 0.35 * t * (1 - t), az + 1.0 - 2.0 * t], m, [0, 40, 0]) for t, h, m in ((0.22, 0.8, "linen"), (0.5, 0.6, "blue shutter"), (0.78, 0.9, "wool blanket"))]
objects.append(group("washing", wash))

# ---- behind the houses: a yard, and a stair up the knoll to a terrace over the roofs
KNOLL = QUAY + 50 * RISE
kx, kz = -19.4, -30.0
knoll = stairs([kx, QUAY, kz + 50 * 0.28], "-z", 1.9, 50, "granite steps", foot=QUAY - 1)
knoll += [box([kx - 0.95, QUAY - 1, kz], [kx + 0.95, KNOLL - 2.2, kz + 3], "harbour wall"),
          box([-22.4, 0, -35.0], [-16.6, KNOLL, kz], "harbour wall"), box([-22.4, KNOLL, -35.0], [-16.6, KNOLL + 0.012, kz], "quay cobbles"),
          box([-22.4, KNOLL, -35.0], [-22.0, KNOLL + 0.8, kz], "harbour wall"), box([-22.46, KNOLL + 0.8, -35.06], [-21.94, KNOLL + 0.92, kz], "granite kerb"),
          box([-22.4, KNOLL, -35.0], [-16.6, KNOLL + 0.8, -34.6], "harbour wall"), box([-22.46, KNOLL + 0.8, -35.06], [-16.54, KNOLL + 0.92, -34.54], "granite kerb"),
          box([-17.0, KNOLL, -35.0], [-16.6, KNOLL + 0.8, kz], "harbour wall"), box([-17.06, KNOLL + 0.8, -35.06], [-16.54, KNOLL + 0.92, kz], "granite kerb")]
knoll += [box([-20.9, KNOLL + 0.42, -34.4], [-18.7, KNOLL + 0.48, -33.95], "oak bench"), box([-20.7, KNOLL, -34.35], [-20.6, KNOLL + 0.42, -34.0], "oak bench"), box([-19.0, KNOLL, -34.35], [-18.9, KNOLL + 0.42, -34.0], "oak bench")]
# the stair's side walls, a block every few steps (nowhere less than 0.9 over
# the tread beside them: the walker steps up onto what is lower than 0.63)
for i in range(10):
    z1 = kz + (50 - 5 * i) * 0.28
    for x in (kx - 1.2, kx + 0.95):
        top = QUAY + 5 * (i + 1) * RISE + 0.9
        knoll.append(box([x, QUAY - 1, z1 - 1.4], [x + 0.25, top, z1], "harbour wall"))
objects.append(group("knoll stair", knoll))
objects.append(lamp(kx - 1.5, QUAY, -17.6, 1, 2.8))
objects.append(lamp(-21.7, KNOLL, -30.4, 1, 2.4))


def tree(name, x, y, z, k, turn):
    """A pine the wind has bent: flat clumps of needles on a leaning trunk."""
    return {"name": name, "type": "union", "position": r([x, y, z], 3), "rotation": [0, turn, 0], "scale": k, "locked": True, "material": "pine needles", "children": [
        capsule([0, -0.6, 0], [0.35, 1.9, 0], 0.17, "pine bark"), capsule([0.35, 1.9, 0], [1.1, 3.7, 0.1], 0.13, "pine bark"), capsule([0.5, 2.3, 0], [-0.5, 3.4, 0.3], 0.08, "pine bark"), capsule([0.9, 3.2, 0.05], [2.1, 3.9, -0.4], 0.07, "pine bark"),
        {"type": "ellipsoid", "radii": [1.5, 0.55, 1.25], "position": [1.25, 4.1, 0.1]}, {"type": "ellipsoid", "radii": [1.0, 0.42, 0.9], "position": [-0.6, 3.65, 0.35]}, {"type": "ellipsoid", "radii": [1.0, 0.4, 0.85], "position": [2.3, 4.05, -0.5]}, {"type": "ellipsoid", "radii": [0.85, 0.4, 0.8], "position": [0.7, 4.75, 0.0]}]}


objects += [tree("pine on the knoll", -23.3, KNOLL - 1.0, -32.6, 1.15, 10), tree("pine by the gatehouse", -2.0, TERRACE, 21.2, 0.85, 150), tree("pine in the yard", -22.3, QUAY - 0.2, -9.5, 1.1, -40)]
# the well, the wood for the winter
objects.append(group("well", [
    *[block([0.23, 0.85, 0.5], [0.635 * math.cos(math.radians(a)), 0.42, 0.635 * math.sin(math.radians(a))], "harbour wall", [0, -a, 0]) for a in range(0, 360, 36)],
    cyl(0.6, 0.02, [0, 0.12, 0], "puddle"), box([-0.72, 0.8, -0.06], [-0.6, 2.1, 0.06], "tarred beam"), box([0.6, 0.8, -0.06], [0.72, 2.1, 0.06], "tarred beam"), cyl(0.07, 1.3, [0, 1.75, 0], "oak rail", [0, 0, 90]),
    block([1.7, 0.06, 0.8], [0, 2.28, 0.27], "slate roof", [35, 0, 0]), block([1.7, 0.06, 0.8], [0, 2.28, -0.27], "slate roof", [-35, 0, 0]), cyl(0.012, 0.8, [0, 1.35, 0], "tarred rope"),
], [-19.6, QUAY, -9.8], [0, 25, 0]))
wood = [cyl(0.11 + 0.012 * ((3 * i + j) % 4), 0.9, [-16.55, QUAY + 0.13 + 0.225 * j, -11.8 + 0.25 * i + 0.125 * (j % 2)], "pine log", [0, 0, 90]) for j in range(5) for i in range(9 - (j % 2))]
objects.append(group("woodpile", wood))

MATERIALS = {
    "tavern plaster": {"color": [0.84, 0.7, 0.5], "color2": [0.72, 0.58, 0.4], "texture": "noise", "texture_scale": 1.3, "roughness": 0.92, "space": "world"},
    "tavern flagstones": {"color": [0.33, 0.27, 0.21], "color2": [0.16, 0.13, 0.1], "texture": "bricks", "texture_scale": 1.7, "roughness": 0.72, "bump": 0.4, "space": "world"},
    "oak floorboards": {"color": [0.36, 0.24, 0.135], "color2": [0.27, 0.175, 0.095], "texture": "stripes", "texture_scale": 4.6, "sharpness": 8, "roughness": 0.72},
    "oak stairs": {"color": [0.4, 0.26, 0.14], "color2": [0.28, 0.17, 0.09], "texture": "wood", "texture_scale": 2, "roughness": 0.72},
    "oak rail": {"color": [0.3, 0.19, 0.1], "color2": [0.2, 0.12, 0.06], "texture": "wood", "texture_scale": 2.5, "roughness": 0.7},
    "oak panels": {"color": [0.33, 0.2, 0.1], "color2": [0.23, 0.135, 0.065], "texture": "stripes", "texture_scale": 4.4, "sharpness": 6, "roughness": 0.7},
    "oak door": {"color": [0.32, 0.2, 0.11], "color2": [0.23, 0.14, 0.075], "texture": "stripes", "texture_scale": 5, "sharpness": 6, "roughness": 0.7},
    "oak deck": {"color": [0.42, 0.3, 0.19], "color2": [0.32, 0.22, 0.14], "texture": "stripes", "texture_scale": 4.6, "sharpness": 6, "roughness": 0.7},
    "oak table": {"color": [0.42, 0.26, 0.13], "color2": [0.34, 0.205, 0.1], "texture": "wood", "texture_scale": 0.9, "roughness": 0.68},
    "oak bench": {"color": [0.38, 0.24, 0.12], "color2": [0.31, 0.19, 0.095], "texture": "wood", "texture_scale": 0.9, "roughness": 0.7},
    "oak stool": {"color": [0.45, 0.29, 0.15], "roughness": 0.7},
    "hearthstone": {"color": [0.3, 0.28, 0.26], "roughness": 0.75},
    "soot": {"color": [0.03, 0.028, 0.026], "roughness": 0.95},
    "fire": {"color": [1, 0.55, 0.15], "emission": [34, 12, 2.2], "light_range": 6.5},
    "fire's edge": {"color": [1, 0.5, 0.12], "emission": [30, 9.5, 1.6], "light_range": 0.5},
    "ember bed": {"color": [0.1, 0.05, 0.03], "color2": [1, 0.35, 0.05], "emission2": [6, 1.5, 0.2], "texture": "cracks", "texture_scale": 9, "roughness": 0.9, "light_range": 0.6},
    "charred log": {"color": [0.12, 0.08, 0.06], "color2": [0.04, 0.03, 0.03], "texture": "wood", "texture_scale": 4, "roughness": 0.9},
    "room light": {"color": [1, 0.8, 0.5], "emission": [60, 34, 13], "light_range": 4.6},
    "bedroom light": {"color": [1, 0.8, 0.5], "emission": [60, 34, 13], "light_range": 3},
    "candlelight": {"color": [1, 0.75, 0.4], "emission": [120, 62, 18], "light_range": 1.8},
    "cart wood": {"color": [0.36, 0.25, 0.16], "color2": [0.22, 0.15, 0.09], "texture": "wood", "texture_scale": 2.5, "roughness": 0.75},
    "rope": {"color": [0.55, 0.43, 0.27], "color2": [0.36, 0.27, 0.16], "texture": "stripes", "texture_scale": 26, "roughness": 0.95},
    "rusty iron": {"color": [0.16, 0.11, 0.09], "color2": [0.27, 0.13, 0.07], "texture": "noise", "texture_scale": 5, "metallic": 0.5, "roughness": 0.65},
    "pine needles": {"color": [0.06, 0.13, 0.06], "color2": [0.025, 0.06, 0.03], "texture": "cells", "texture_scale": 5, "warp": 0.4, "roughness": 0.95, "bump": 2.2},
    "pine bark": {"color": [0.26, 0.15, 0.09], "color2": [0.13, 0.08, 0.05], "texture": "cracks", "texture_scale": 5, "roughness": 0.95},
    "pine log": {"color": [0.5, 0.35, 0.2], "color2": [0.3, 0.19, 0.1], "texture": "wood", "texture_scale": 5, "roughness": 0.9},
    "gull white": {"color": [0.85, 0.85, 0.83], "roughness": 0.8},
    "gull grey": {"color": [0.36, 0.38, 0.41], "roughness": 0.8},
    "gull bill": {"color": [0.8, 0.5, 0.1], "roughness": 0.5},
    "ginger fur": {"color": [0.6, 0.29, 0.1], "color2": [0.42, 0.18, 0.06], "texture": "stripes", "texture_scale": 14, "sharpness": 2, "roughness": 0.95},
    "parchment": {"color": [0.75, 0.65, 0.45], "color2": [0.45, 0.33, 0.2], "texture": "cracks", "texture_scale": 7, "warp": 0.6, "roughness": 0.9},
    "tarred leather": {"color": [0.12, 0.07, 0.05], "roughness": 0.6},
    "sunken oak": {"color": [0.17, 0.14, 0.09], "color2": [0.1, 0.1, 0.06], "texture": "wood", "texture_scale": 3, "roughness": 0.9},
    "sunken gold": {"color": [1.0, 0.74, 0.25], "color2": [0.7, 0.42, 0.08], "texture": "spots", "texture_scale": 14, "metallic": 0.7, "roughness": 0.35, "emission": [1.5, 0.75, 0.06], "light_range": 0.8},
    "sign board": {"color": [0.06, 0.12, 0.13], "roughness": 0.5},
    "gilded brass": {"color": [0.95, 0.7, 0.28], "metallic": 1, "roughness": 0.28},
    "candle wax": {"color": [0.85, 0.8, 0.65], "roughness": 0.5},
    "wool blanket": {"color": [0.4, 0.1, 0.08], "color2": [0.6, 0.5, 0.38], "texture": "grid", "texture_scale": 4, "roughness": 0.95},
    "wool rug": {"color": [0.35, 0.09, 0.07], "color2": [0.55, 0.42, 0.25], "texture": "hexagons", "texture_scale": 3, "roughness": 0.95},
    "linen": {"color": [0.8, 0.77, 0.7], "roughness": 0.95},
    "red hull": {"color": [0.45, 0.07, 0.05], "roughness": 0.6},
    "blue hull": {"color": [0.08, 0.2, 0.36], "roughness": 0.6},
    "green hull": {"color": [0.08, 0.24, 0.16], "roughness": 0.6},
    "white hull": {"color": [0.8, 0.78, 0.72], "roughness": 0.6},
    "boat deck": {"color": [0.46, 0.33, 0.2], "color2": [0.3, 0.2, 0.12], "texture": "wood", "texture_scale": 2.5, "roughness": 0.75},
    "pine mast": {"color": [0.45, 0.3, 0.16], "roughness": 0.5},
    "tan sail": {"color": [0.45, 0.2, 0.1], "roughness": 0.9},
    "cream sail": {"color": [0.75, 0.68, 0.54], "roughness": 0.9},
    "tarred rope": {"color": [0.09, 0.07, 0.05], "roughness": 0.9},
    "jetty planks": {"color": [0.4, 0.33, 0.26], "color2": [0.29, 0.235, 0.18], "texture": "stripes", "texture_scale": 4.2, "sharpness": 8, "roughness": 0.75},
    "mooring post": {"color": [0.2, 0.15, 0.11], "color2": [0.11, 0.09, 0.07], "texture": "wood", "texture_scale": 3, "roughness": 0.85},
    "crate boards": {"color": [0.5, 0.35, 0.2], "color2": [0.36, 0.245, 0.135], "texture": "stripes", "texture_scale": 6, "sharpness": 7, "roughness": 0.8},
    "crate frame": {"color": [0.56, 0.4, 0.24], "color2": [0.42, 0.29, 0.17], "texture": "wood", "texture_scale": 3, "roughness": 0.75},
    "barrel oak": {"color": [0.4, 0.25, 0.13], "color2": [0.26, 0.15, 0.08], "texture": "wood", "texture_scale": 3, "roughness": 0.72},
    "hoop iron": {"color": [0.14, 0.13, 0.13], "metallic": 0.8, "roughness": 0.45},
    "tin": {"color": [0.6, 0.6, 0.58], "metallic": 0.9, "roughness": 0.35},
    "brass": {"color": [0.75, 0.55, 0.25], "metallic": 1, "roughness": 0.3},
    "clay plate": {"color": [0.7, 0.62, 0.5], "roughness": 0.35},
    "glazed clay": {"color": [0.3, 0.16, 0.09], "roughness": 0.25},
    "green bottle": {"color": [0.03, 0.16, 0.06], "roughness": 0.08},
    "brown bottle": {"color": [0.16, 0.06, 0.015], "roughness": 0.08},
    "blue bottle": {"color": [0.03, 0.08, 0.22], "roughness": 0.08},
    # the ground and the walls (their names say what they sound like)
    "quay cobbles": {"color": [0.33, 0.31, 0.29], "color2": [0.13, 0.12, 0.12], "texture": "cells", "texture_scale": 6.5, "roughness": 0.68, "roughness2": 0.7, "bump": 0.7, "space": "world"},
    "granite kerb": {"color": [0.47, 0.45, 0.43], "color2": [0.36, 0.34, 0.33], "texture": "noise", "texture_scale": 5, "roughness": 0.7, "space": "world"},
    "granite steps": {"color": [0.44, 0.42, 0.39], "color2": [0.32, 0.31, 0.29], "texture": "noise", "texture_scale": 3, "roughness": 0.75, "space": "world"},
    "harbour wall": {"name": "", "color": [0.42, 0.385, 0.34], "color2": [0.29, 0.265, 0.235], "texture": "bricks", "texture_scale": 2.0, "warp": 0.12, "roughness": 0.85, "bump": 0.45, "space": "world"},
    "puddle": {"color": [0.05, 0.05, 0.05], "roughness": 0.03},
    "wet stone": {"color": [0.08, 0.11, 0.06], "color2": [0.13, 0.13, 0.1], "texture": "noise", "texture_scale": 3, "roughness": 0.5, "space": "world"},
    "wet steps": {"color": [0.2, 0.21, 0.17], "color2": [0.1, 0.13, 0.08], "texture": "noise", "texture_scale": 2, "roughness": 0.6, "space": "world"},
    "sand bed": {"color": [0.3, 0.27, 0.19], "color2": [0.14, 0.17, 0.1], "texture": "noise", "texture_scale": 0.5, "roughness": 0.95, "space": "world"},
    "whitewashed stone": {"color": [0.86, 0.83, 0.77], "color2": [0.76, 0.72, 0.65], "texture": "noise", "texture_scale": 1.2, "roughness": 0.8},
    "ochre plaster": {"color": [0.72, 0.47, 0.2], "color2": [0.6, 0.37, 0.15], "texture": "noise", "texture_scale": 1.1, "roughness": 0.9, "space": "world"},
    "grey plaster": {"color": [0.5, 0.5, 0.48], "color2": [0.4, 0.4, 0.4], "texture": "noise", "texture_scale": 1.1, "roughness": 0.9, "space": "world"},
    "white plaster": {"color": [0.82, 0.79, 0.72], "color2": [0.7, 0.67, 0.6], "texture": "noise", "texture_scale": 1.1, "roughness": 0.9, "space": "world"},
    "red boards": {"color": [0.42, 0.09, 0.06], "color2": [0.33, 0.066, 0.045], "texture": "stripes", "texture_scale": 4, "sharpness": 5, "roughness": 0.8},
    "blue boards": {"color": [0.17, 0.3, 0.38], "color2": [0.13, 0.24, 0.31], "texture": "stripes", "texture_scale": 4, "sharpness": 5, "roughness": 0.8},
    "red tiles": {"color": [0.42, 0.15, 0.08], "color2": [0.24, 0.08, 0.05], "texture": "scales", "texture_scale": 3.2, "roughness": 0.75, "bump": 0.8},
    "slate roof": {"color": [0.15, 0.16, 0.19], "color2": [0.08, 0.085, 0.1], "texture": "scales", "texture_scale": 3.2, "roughness": 0.68, "bump": 0.8},
    "chimney brick": {"color": [0.36, 0.16, 0.1], "color2": [0.25, 0.2, 0.17], "texture": "bricks", "texture_scale": 4, "roughness": 0.9, "space": "world"},
    "clay pot": {"color": [0.5, 0.24, 0.13], "roughness": 0.8},
    "tarred beam": {"color": [0.07, 0.05, 0.04], "roughness": 0.8},
    "window frame": {"color": [0.72, 0.69, 0.62], "roughness": 0.6},
    "lit panes": {"color": [1, 0.75, 0.4], "color2": [0.12, 0.08, 0.05], "emission": [5.5, 3.0, 1.05], "emission2": [0, 0, 0], "texture": "grid", "texture_scale": 2.2, "roughness": 0.4, "light_range": 0.7},
    "lamplit panes": {"color": [1, 0.75, 0.4], "color2": [0.12, 0.08, 0.05], "emission": [7, 3.8, 1.35], "emission2": [0, 0, 0], "texture": "grid", "texture_scale": 2.2, "roughness": 0.4, "light_range": 3.5},
    "dark panes": {"color": [0.03, 0.04, 0.055], "color2": [0.5, 0.48, 0.43], "texture": "grid", "texture_scale": 2.2, "roughness": 0.08, "roughness2": 0.6},
    "green door": {"color": [0.07, 0.16, 0.12], "roughness": 0.65},
    "white door": {"color": [0.65, 0.63, 0.58], "roughness": 0.65},
    "red door": {"color": [0.38, 0.06, 0.04], "roughness": 0.65},
    "blue shutter": {"color": [0.1, 0.2, 0.3], "roughness": 0.65},
    "black iron": {"color": [0.05, 0.05, 0.055], "metallic": 0.7, "roughness": 0.5},
    "red iron": {"color": [0.45, 0.06, 0.04], "metallic": 0.2, "roughness": 0.4},
    "iron steps": {"color": [0.12, 0.12, 0.13], "color2": [0.2, 0.19, 0.18], "metallic": 0.8, "texture": "checker", "texture_scale": 14, "roughness": 0.45},
    "iron column": {"color": [0.1, 0.1, 0.11], "metallic": 0.8, "roughness": 0.45},
    "iron deck": {"color": [0.16, 0.16, 0.17], "metallic": 0.7, "roughness": 0.5},
    "lamplight": {"color": [1, 0.8, 0.5], "emission": [46, 24, 8], "light_range": 7},
    "beacon": {"color": [1, 0.92, 0.75], "emission": [52, 42, 26], "light_range": 16},
}
MATERIALS["harbour wall"].pop("name")
# What is not meant to shine is rough enough (0.86) that ray sends no ray to
# see what it mirrors: at 0.7 every stone seen aslant cost one, more than half
# of the frame, and caught the lamps as speckles. (Iron as rough as that is
# paint: a metal with nothing to mirror is black.)
SHINES = {"puddle", "lit panes", "lamplit panes", "dark panes", "green bottle", "brown bottle", "blue bottle", "glazed clay", "clay plate", "tin", "brass", "gilded brass", "sunken gold", "hoop iron"}
for name, m in MATERIALS.items():
    if name not in SHINES and "roughness" in m:
        for k in ("roughness", "roughness2"):
            if k in m:
                m[k] = max(m[k], 0.86)
        if "metallic" in m:
            m["metallic"] = 0.2


def mirrored(o, axis):
    """`o` as seen in a mirror across the x, y or z axis (0 to 2)."""
    o = json.loads(json.dumps(o))
    for k in ("position", "a", "b"):
        if k in o:
            o[k][axis] = r([-o[k][axis]], 4)[0] + 0.0
    if "rotation" in o:
        o["rotation"] = [v if i == axis else -v + 0.0 for i, v in enumerate(o["rotation"])]
    return o


def parted(o):
    """`o` with every plain union in it a group of its parts, and what a
    mirror doubles written out: a box or a ball of a group is found at once,
    where a union is marched, and every kind of union is a function of its own
    in the GPU's shader (with 31 kinds that took five times as long to build
    as with 20). Left as they are: what blends, what is cut out of something,
    what is turned on a lathe and the barrels, one kind each."""
    if o["type"] == "group":
        return {**o, "children": [parted(c) for c in o["children"]]}
    if o["type"] != "union" or o.get("smooth") or all(c["type"] == "cone" for c in o["children"]):
        return o
    parts = []
    for c in o["children"]:
        if c["type"] != "mirror":
            parts.append(parted(c))
            continue
        inner = c["child"]["children"] if c["child"]["type"] == "union" else [c["child"]]
        for axis in ("xyz".index(a) for a in c["axes"]):
            inner = inner + [mirrored(i, axis) for i in inner]
        parts += inner
    # (what lies across the mirror's middle is there once, 0 and 0.0 alike)
    once = {json.dumps(json.loads(json.dumps(p), parse_int=float), sort_keys=True): p for p in parts}
    return {**o, "type": "group", "children": list(once.values())}


def scaled(o, k):
    """`o` k times as large, in its numbers."""
    o = {key: r([v], 4)[0] * k if key in ("radius", "top_radius", "height", "thickness") else [x * k for x in v] if key in ("position", "size", "radii", "a", "b") else v for key, v in o.items()}
    if "children" in o:
        o["children"] = [scaled(c, k) for c in o["children"]]
    return o


def alike(o, turned=False):
    """`o` with its shapes placed in one way: a scale in their numbers, and
    round ones that stand upright, in nothing that is turned, a turn that
    does not show. (One that is not turned or not scaled is another function
    in the shader than one that is.)"""
    if o["type"] == "group":
        k = o.get("scale", 1)
        if k != 1:
            o = {**{key: v for key, v in o.items() if key != "scale"}, "children": [scaled(c, k) for c in o["children"]]}
        return {**o, "children": [alike(c, turned or any(o.get("rotation", []))) for c in o["children"]]}
    if not turned and not any(o.get("rotation", [])) and (o["type"] in ("cylinder", "cone", "torus") or o["type"] == "union" and not o.get("smooth") or o["type"] == "mirror"):
        return {**o, "rotation": [0, 7, 0]}
    if not turned and not any(o.get("rotation", [])) and o["type"] in ("capsule", "ellipsoid"):
        return {**o, "rotation": [0, 0.01, 0]}
    return o


objects = [alike(parted(o)) for o in objects]

write('harbour', {
    "description": "A small old harbour at sundown, made to be walked in (Tab): down the stair to the quay, into the tavern, along the mole and up the lighthouse.",
    "camera": {"position": [-4.3, TERRACE + 1.66, 13.6], "look_at": [8.6, 2.6, -14], "fov": 55, "speed": 4},
    "environment": {"preset": "golden", "time_of_day": 17.94, "sun_azimuth": -48, "sun_elevation": 50, "clouds": 0.35, "fog_density": 0.0016},
    "render": {"animate_water": True},
    "views": [view(n, p, t, f) for n, p, t, f in (
        ("the harbour", (-4.3, TERRACE + 1.66, 13.6), (8.6, 2.6, -14), 55),
        ("along the quay", (-2.4, QUAY + 1.66, 6.4), (-3.6, 2.6, -14), 60),
        ("in the tavern", (-8.3, F0 + 1.6, -6.5), (-13.6, F0 + 1.0, -3.3), 62),
        ("from the balcony", (-5.95, F1 + 1.62, -3.2), (14, 3.0, -21), 58),
        ("on the jetty", (1.2, QUAY + 1.45, -25.3), (14, 3.4, -29.6), 60),
        ("over the roofs", (-17.45, KNOLL + 1.8, -32.6), (18, 5.0, -19), 58),
        ("up the lighthouse", (35.6, WALK + 1.66, -36.75), (37.5, WALK + 6.5, -36.1), 80),
        ("from the gallery", (34.7, WALK + 15.84 + 1.66, -34.6), (-8, 3, -9), 52))],
    "materials": MATERIALS,
    "objects": objects,
})
print(len(objects), 'top-level objects,', sum(len(o['children']) if o['type'] == 'group' else 1 for o in objects), 'members')

"""Draws the picture on the website and in the Store screenshots: a valley cut from paper.
It is DepthPaper's own picture, so everybody may see what the program makes of it.

  blender --background --factory-startup --python assets/artwork/paper-valley.py -- OUT.png [WIDTH]
"""
import math, random, sys
import bpy

args = sys.argv[sys.argv.index("--") + 1:]
out, width = args[0], int(args[1]) if len(args) > 1 else 3840
rnd = random.Random(11)

bpy.ops.wm.read_factory_settings(use_empty=True)
scene = bpy.context.scene


def color(code):
    c = [int(code[i:i + 2], 16) / 255 for i in (1, 3, 5)]
    return [v / 12.92 if v <= 0.04045 else ((v + 0.055) / 1.055) ** 2.4 for v in c]


def paper(name, code, glow=0.0):
    m = bpy.data.materials.new(name)
    m.use_nodes = True
    n, link = m.node_tree.nodes, m.node_tree.links
    b = n["Principled BSDF"]
    b.inputs["Roughness"].default_value = 0.85
    b.inputs["Specular IOR Level"].default_value = 0.2
    where = n.new("ShaderNodeTexCoord")
    # The grain of the paper: long soft waves and fine fibres.
    mottle = n.new("ShaderNodeTexNoise")
    mottle.inputs["Scale"].default_value, mottle.inputs["Detail"].default_value = 1.6, 5
    link.new(where.outputs["Object"], mottle.inputs["Vector"])
    mix = n.new("ShaderNodeMix")
    mix.data_type = "RGBA"
    link.new(mottle.outputs["Fac"], mix.inputs["Factor"])
    c = color(code)
    mix.inputs["A"].default_value = [v * 0.86 for v in c] + [1]
    mix.inputs["B"].default_value = [min(v * 1.14, 1) for v in c] + [1]
    link.new(mix.outputs["Result"], b.inputs["Base Color"])
    grain = n.new("ShaderNodeTexNoise")
    grain.inputs["Scale"].default_value, grain.inputs["Detail"].default_value = 60, 8
    link.new(where.outputs["Object"], grain.inputs["Vector"])
    bump = n.new("ShaderNodeBump")
    bump.inputs["Strength"].default_value, bump.inputs["Distance"].default_value = 0.35, 0.01
    link.new(grain.outputs["Fac"], bump.inputs["Height"])
    link.new(bump.outputs["Normal"], b.inputs["Normal"])
    if glow:
        b.inputs["Emission Color"].default_value = c + [1]
        b.inputs["Emission Strength"].default_value = glow
    return m


def cut(shapes, z, material, thick=0.022, tilt=0.0):
    """A sheet of paper with these outlines (lists of points; inner ones are holes)."""
    c = bpy.data.curves.new("sheet", "CURVE")
    c.dimensions, c.fill_mode = "2D", "BOTH"
    c.extrude, c.bevel_depth, c.bevel_resolution = thick, 0.006, 2
    for pts in shapes:
        s = c.splines.new("POLY")
        s.points.add(len(pts) - 1)
        for p, (x, y) in zip(s.points, pts):
            p.co = (x, y, 0, 1)
        s.use_cyclic_u = True
    o = bpy.data.objects.new("sheet", c)
    o.data.materials.append(material)
    o.location.z, o.rotation_euler.x = z, tilt
    scene.collection.objects.link(o)
    return o


def noise(x, seed, octaves=5, rough=0.5):
    r = random.Random(seed)
    v, a, f = 0.0, 1.0, 1.0
    for _ in range(octaves):
        v += a * math.sin(x * f + r.uniform(0, 6.283)) * math.cos(x * f * 0.63 + r.uniform(0, 6.283))
        a *= rough
        f *= 2.07
    return v


def ridge(half, base, height, seed, peaks, step=0.02):
    """Mountains: the highest of several slopes, with small ledges."""
    pts = []
    x = -half
    while x <= half:
        y = max(h - abs(x - px) * s for px, h, s in peaks)
        y = max(y, 0.0) * height + 0.10 * noise(x * 3.1, seed, 6, 0.55) + base
        pts.append((x, y))
        x += step
    return [(-half, -9.0)] + pts + [(half, -9.0)]


def hill(half, base, height, seed, scale=0.5, step=0.05):
    pts = []
    x = -half
    while x <= half:
        pts.append((x, base + height * noise(x * scale, seed, 3, 0.4)))
        x += step
    return pts


def pine(x, y, h, seed):
    """A fir: tiers of branches with a trunk."""
    r = random.Random(seed)
    tiers = r.randint(6, 8)
    w = h * r.uniform(0.20, 0.25)
    left, right = [], []
    for i in range(tiers):
        a, b = i / tiers, (i + 1) / tiers
        ya, yb = y + h * (1 - a * 0.88), y + h * (1 - b * 0.88)
        out_w = w * (0.16 + b * 0.92) * r.uniform(0.92, 1.08)
        in_w = w * (0.10 + a * 0.60)
        left += [(x - in_w, ya - (ya - yb) * 0.05), (x - out_w, yb - h * 0.015)]
        right += [(x + in_w, ya - (ya - yb) * 0.05), (x + out_w * r.uniform(0.94, 1.06), yb - h * 0.015)]
    t = w * 0.13
    top = [(x, y + h)]
    base = [(x + t, y + h * 0.13), (x + t, y - 0.2), (x - t, y - 0.2), (x - t, y + h * 0.13)]
    return top + right[1:] + base + left[1:][::-1]


def circle(x, y, r, n=96):
    return [(x + r * math.cos(i / n * math.tau), y + r * math.sin(i / n * math.tau)) for i in range(n)]


def cloud(x, y, s, seed):
    """Overlapping round puffs with a flat base, as one outline."""
    r = random.Random(seed)
    puffs = [(-1.25, 0.0, 0.42), (-0.62, 0.25, 0.60), (0.08, 0.42, 0.74), (0.80, 0.2, 0.56), (1.38, 0.0, 0.38)]
    puffs = [(a + r.uniform(-.08, .08), b, c * r.uniform(.92, 1.08)) for a, b, c in puffs]
    pts = []
    for i in range(181):
        px = -1.75 + 3.6 * i / 180
        tops = [b + math.sqrt(c * c - (px - a) ** 2) for a, b, c in puffs if abs(px - a) < c]
        if tops:
            pts.append((x + px * s, y + max(max(tops), -0.2) * s))
    return [(pts[0][0], y - 0.24 * s)] + pts + [(pts[-1][0], y - 0.24 * s)]


# From the sky to the viewer.
cut([[(-30, -9), (30, -9), (30, 16), (-30, 16)]], -13.0, paper("sky", "#F6DDB8"))
for i, (r, c) in enumerate([(4.7, "#F8D2A2"), (3.45, "#F9C083"), (2.25, "#FCEFD2")]):
    cut([circle(2.6, 2.9, r)], -12.4 + i * 0.35, paper(f"sun{i}", c, 0.55 if i == 2 else 0.0))

cut([ridge(19, -0.6, 1.0, 3, [(-9.5, 4.6, .62), (-3.4, 3.4, .55), (4.6, 3.9, .60), (11.5, 5.0, .58)])], -10.4, paper("m1", "#BFD8CB"))
cut([ridge(17, -1.1, 1.0, 8, [(-6.4, 4.5, .74), (0.6, 2.5, .6), (8.0, 4.4, .72), (14.0, 3.4, .6)])], -8.6, paper("m2", "#86BCAF"))
cut([ridge(15, -1.7, 1.0, 21, [(-11.0, 4.6, .70), (-2.6, 2.6, .55), (4.4, 3.1, .66), (11.6, 4.3, .70)])], -7.0, paper("m3", "#4A9C8F"))

for x, y, s, z, k in [(-5.6, 4.0, .95, -7.7, 1), (6.5, 4.75, .72, -6.2, 2), (-1.9, 3.05, .55, -9.2, 3)]:
    cut([cloud(x, y, s, k)], z, paper(f"cloud{k}", "#FFF9EC"))


def forest(z, base, height, seed, scale, tone, trees, gap, half):
    ground = hill(half, base, height, seed, scale)
    m = paper(f"forest{seed}", tone)
    cut([[(-half, -9)] + ground + [(half, -9)]], z, m)
    r = random.Random(seed)
    x = -half
    n = 0
    while x < half:
        i = min(int((x + half) / 0.05), len(ground) - 1)
        h = r.uniform(*trees)
        # The middle stays open, so that the eye goes through the valley.
        if abs(x - 0.4) > gap * r.uniform(0.75, 1.25):
            cut([pine(x, ground[i][1] - 0.12, h, seed * 100 + n)], z + 0.06 + 0.07 * (n % 3), m)
        x += h * r.uniform(0.27, 0.55)
        n += 1


forest(-5.0, -1.55, 0.22, 5, 0.45, "#2C8479", (0.8, 1.45), 1.7, 12)
forest(-3.4, -1.95, 0.22, 6, 0.50, "#14695F", (1.15, 2.0), 2.7, 10)

# The river: a bright band that winds towards the viewer.
river = []
for side in (1, -1):
    line = []
    for i in range(61):
        t = i / 60
        mid = 0.55 + 0.75 * math.sin(t * 9.0) * (0.35 + t)
        line.append((mid + side * (0.03 + 0.95 * t ** 1.3), -1.70 - 1.9 * t))
    river += line if side == 1 else line[::-1]
cut([river], -2.95, paper("river", "#E9F2E4"), 0.012, tilt=-0.10)

# The near bank with a cabin.
near = hill(8, -2.35, 0.16, 14, 0.62)
bank = paper("bank", "#0B534B")
cut([[(-8, -9)] + [(x, y - 0.55 * math.exp(-((x - .9) / 1.1) ** 2)) for x, y in near] + [(8, -9)]], -1.9, bank)
wood, roof, lamp = paper("wood", "#B5523B"), paper("roof", "#FFF3DE"), paper("lamp", "#FFD57A", 5.0)
cx, cy = -2.05, -2.30
wall = [(cx - .52, cy), (cx + .52, cy), (cx + .52, cy + .62), (cx, cy + 1.08), (cx - .52, cy + .62)]
window = [(cx - .17, cy + .30), (cx - .17, cy + .62), (cx + .17, cy + .62), (cx + .17, cy + .30)]
cut([wall, window], -1.62, wood, 0.05)
cut([[(cx - .4, cy + .1), (cx + .4, cy + .1), (cx + .4, cy + .75), (cx - .4, cy + .75)]], -1.72, lamp, 0.005)
cut([[(cx - .012, cy + .3), (cx + .012, cy + .3), (cx + .012, cy + .62), (cx - .012, cy + .62)]], -1.60, wood, 0.012)
cut([[(cx - .74, cy + .50), (cx - .66, cy + .40), (cx, cy + 1.02), (cx + .66, cy + .40), (cx + .74, cy + .50), (cx, cy + 1.22)]], -1.54, roof, 0.09)
cut([[(cx + .26, cy + .80), (cx + .40, cy + .80), (cx + .40, cy + 1.22), (cx + .26, cy + 1.22)]], -1.66, wood, 0.03)

for i, (x, h, z) in enumerate([(-4.35, 2.7, -1.75), (-3.45, 1.9, -1.45), (3.15, 2.2, -1.70), (4.05, 3.0, -1.45), (4.75, 2.2, -1.2), (-4.9, 2.1, -1.2)]):
    cut([pine(x, -2.55, h, 900 + i)], z, bank)

# Dark trees and grass right in front of the viewer frame the picture.
dark = paper("dark", "#063A35")
for i, (x, y, h, z) in enumerate([(-3.55, -3.1, 4.7, 0.55), (-2.75, -2.95, 2.5, 0.85), (3.75, -3.1, 4.3, 0.5), (3.0, -2.95, 2.2, 0.9)]):
    cut([pine(x, y, h, 700 + i)], z, dark, 0.03)
grass = []
x = -4.6
while x < 4.6:
    base = -1.80 + 0.12 * noise(x * .8, 31, 3) + 0.16 * (abs(x) / 3.4) ** 2
    grass += [(x, base), (x + rnd.uniform(.0, .09), base + rnd.uniform(.10, .30)), (x + .07, base + .02)]
    x += rnd.uniform(.07, .12)
cut([[(-4.6, -6)] + grass + [(4.6, -6)]], 1.15, dark, 0.03)

birds = paper("birds", "#0B534B")
for x, y, s, a in [(-.75, 3.75, .27, .1), (-.2, 4.02, .20, -.1), (-1.25, 4.1, .16, .15)]:
    w = [(-1, .32), (-.5, .52), (0, .06), (.5, .56), (1, .30), (.5, .34), (0, -.16), (-.5, .32)]
    cut([[(x + s * (px * math.cos(a) - py * math.sin(a)), y + s * (px * math.sin(a) + py * math.cos(a))) for px, py in w]], -4.6, birds, 0.01)

cam = bpy.data.objects.new("camera", bpy.data.cameras.new("camera"))
cam.location = (0, 0.55, 9.6)
cam.data.lens, cam.data.sensor_width = 37, 36
cam.data.shift_y = 0.012
cam.data.dof.use_dof = False
scene.collection.objects.link(cam)
scene.camera = cam


def area(at, to, size, power, tint):
    l = bpy.data.lights.new("area", "AREA")
    l.size, l.energy, l.color = size, power, tint
    o = bpy.data.objects.new("area", l)
    o.location = at
    d = [b - a for a, b in zip(at, to)]
    from mathutils import Vector
    o.rotation_euler = Vector(d).to_track_quat("-Z", "Y").to_euler()
    scene.collection.objects.link(o)


area((-7, 9, 15), (0, 0, -5), 2.4, 5200, (1.0, .94, .84))
area((10, 6, 5), (0, 0, -6), 7.0, 500, (.80, .93, 1.0))
area((2.6, 8, -9.5), (2.6, 2, -12.5), 6.0, 420, (1.0, .82, .60))
world = bpy.data.worlds.new("world")
world.use_nodes = True
world.node_tree.nodes["Background"].inputs[0].default_value = (.85, .93, .95, 1)
world.node_tree.nodes["Background"].inputs[1].default_value = 0.42
scene.world = world

r = scene.render
r.engine = "CYCLES"
prefs = bpy.context.preferences.addons["cycles"].preferences
for kind in ("OPTIX", "CUDA", "HIP", "ONEAPI"):
    try:
        prefs.compute_device_type = kind
        prefs.get_devices()
        for d in prefs.devices:
            d.use = d.type == kind
        if any(d.use for d in prefs.devices):
            scene.cycles.device = "GPU"
            break
    except TypeError:
        pass
scene.cycles.samples = 192 if width > 2000 else 48
scene.cycles.use_denoising = True
scene.view_settings.view_transform = "AgX"
scene.view_settings.look = "AgX - Medium High Contrast"
scene.view_settings.exposure = 0.45
r.resolution_x, r.resolution_y = width, width * 9 // 16
r.filepath = out
r.image_settings.file_format = "PNG"
bpy.ops.render.render(write_still=True)

"""PBR for the courtyard, derived from Hidden Alley's CC0 scans inside Blender.

Image arrays are bottom-up, like Blender UVs. Sample the untransformed scan
values for pigment recipes in sRGB and write only linear data to the other maps.
The material graph stays directly readable by the Falx exporter and Cycles.
"""
from pathlib import Path
from tempfile import TemporaryDirectory

import bpy
import numpy as np

from common import WORK

YARD = WORK.parent / "yard" / "maps"
WALL_SIZE = (8.2, 4.8)
STONE_SIZE = (2.6, 3.8)
OAK_WIDTH = 1536
OAK_BORDER = 128
STILE_WIDTH = 128

# Small parts share a single trim sheet. sRGB, perceptual roughness, metallic.
TRIM = {
    "iron": ((33, 34, 32), .47, .69),
    "patina": ((105, 75, 44), .44, .72),
    "bronze": ((208, 143, 77), .30, .84),
    "polish": ((236, 196, 130), .24, .87),
    "mortar": ((50, 46, 41), .91, .0),
    "clay": ((162, 86, 53), .57, .0),
    "rim": ((196, 115, 76), .46, .0),
    "soil": ((43, 30, 20), .78, .0),
    "stem": ((61, 74, 36), .57, .0),
    "leaf": ((51, 99, 51), .33, .0),
    "shoot": ((97, 134, 62), .39, .0),
    "shade": ((36, 72, 41), .41, .0),
    "bud": ((131, 18, 32), .54, .0),
    "petal": ((216, 32, 48), .47, .0),
    "tip": ((252, 75, 76), .51, .0),
    "pollen": ((255, 169, 57), .49, .0),
}


def _scan(stem, channel="diff"):
    suffix = "png" if channel == "disp" else "jpg"
    path = WORK / "textures" / f"{stem}_{channel}_1k.{suffix}"
    # A private datablock keeps the source material's color space untouched.
    image = bpy.data.images.load(str(path), check_existing=False)
    try:
        image.colorspace_settings.name = "Non-Color"
        width, height = image.size
        pixels = np.empty((height, width, 4), np.float32)
        image.pixels.foreach_get(pixels.ravel())
        return pixels[..., :3] if channel == "diff" else pixels[..., 0]
    finally:
        bpy.data.images.remove(image)


def _write(name, values):
    path = YARD / f"yard_{name}.png"
    height, width = values.shape[:2]
    rgba = np.ones((height, width, 4), np.float32)
    rgba[..., :3] = np.clip(values if values.ndim == 3 else values[..., None], 0., 1.)
    image = bpy.data.images.new(name, width, height, alpha=False, is_data=True)
    try:
        image.file_format = "PNG"
        image.pixels.foreach_set(rgba.ravel())
        # The bake snapshots every PNG directly under maps/. Keep unfinished
        # images out of that listing, then publish atomically on the same drive.
        with TemporaryDirectory(dir=YARD, prefix=".pending-") as folder:
            stage = Path(folder) / path.name
            image.save(filepath=str(stage))
            if not path.is_file() or path.read_bytes() != stage.read_bytes():
                stage.replace(path)
    finally:
        bpy.data.images.remove(image)
    return path


def _normal(height, size):
    dv, du = np.gradient(height, size[1] / height.shape[0], size[0] / height.shape[1])
    n = np.stack((-du, -dv, np.ones_like(du)), axis=-1)
    return .5 + .5 * n / np.sqrt(1. + du * du + dv * dv)[..., None]


def _mix(a, b, mask):
    return a + (b - a) * np.clip(mask[..., None], 0., 1.)


def _wall():
    # A unique wall chart preserves the waterline and breaks up the repeat of
    # the brick courses. Keep 10 cm courses even when the texture is resized.
    x = ((np.arange(1536, dtype=np.float32) + .5) / 1536 - .5) * WALL_SIZE[0]
    z = ((np.arange(896, dtype=np.float32)[:, None] + .5) / 896) * WALL_SIZE[1] - .2

    def sample(stem, width, height, channel="diff"):
        a = _scan(stem, channel)
        return a[np.floor(z * a.shape[0] / height).astype(int) % a.shape[0],
                 np.floor(x * a.shape[1] / width).astype(int) % a.shape[1]]

    brick = sample("wall_bricks_plaster", 1.47, 1.30)
    joints = sample("wall_bricks_plaster", 1.47, 1.30, "disp")
    cracks = sample("cracked_concrete_wall", 4.73, 4.31)[..., 1]
    rain = sample("grey_plaster", 1.82, 5.72)[..., 1]
    damp = np.clip((.82 - z + (rain - .5) * 1.1 + (cracks - .7) * .7) * 1.35, 0., 1.)
    wash = (brick[..., 1] - .46) * .96 + (cracks - .68) * .54 + (rain - .51) * .37
    color = np.array([.351, .429, .384], np.float32) * (1. + wash[..., None])
    chips = (brick[..., 0] - brick[..., 1] - .132) * 8. + (.58 - cracks) * 2.1
    color = _mix(color, brick * [.95, .73, .63], chips * (.56 + damp))
    color = _mix(color, color * [.52, .54, .42], damp)
    height = .014 * joints + .0013 * cracks + .0007 * rain
    return (_write("wash_diff", color), _write("wash_rough", .74 + wash * .28 - damp * .24),
            _write("wash_nor_gl", _normal(height, WALL_SIZE)))


def _stone():
    cracked = _scan("cracked_concrete_wall")
    grain = _scan("grey_plaster")[..., 1]
    z = (np.arange(1024, dtype=np.float32)[:, None] + .5) / 1024 * STONE_SIZE[1] - .2
    wet = np.clip((.87 - z) * 1.45 + (grain - .5) * 1.35, 0., 1.)
    color = (.57 * cracked + [.32, .30, .27]) * [.80, .691, .603] * (.74 + .50 * grain[..., None])
    color *= (1. - .48 * wet[..., None])
    height = .013 * _scan("cracked_concrete_wall", "disp") + .0028 * grain
    return (_write("stone_diff", color), _write("stone_rough", .61 + grain * .19 - .33 * wet),
            _write("stone_nor_gl", _normal(height, STONE_SIZE)))


def _wood():
    # Keep the original metre scale on all the old pieces. The horizontal
    # repeat crosses two seams, so pad both ends before adding the two stiles.
    plank = _scan("old_wood_floor")
    wear = np.maximum(plank[..., 0] - .39, 0.)
    color = plank * [1.085, .60, .35] + wear[..., None] * [.32, .37, .30]
    height = .019 * _scan("old_wood_floor", "disp") + .001 * plank[..., 0]
    rough = .31 + .45 * plank[..., 1]

    def pad(values):
        return np.concatenate((values[:, -OAK_BORDER:], values, values[:, :OAK_BORDER]), axis=1)

    colors, heights, finishes = [pad(color)], [pad(height)], [pad(rough)]
    # Exposed heartwood on the inner arrises. Stronger near the latch and
    # along the rain-split foot. The warm wood still uses reflected light.
    u = np.arange(STILE_WIDTH, dtype=np.float32)
    z = (np.arange(1024, dtype=np.float32)[:, None] / 1024 - .06) * 3.4
    handle = np.exp(-((z - 1.35) / .19) ** 2)
    foot = np.exp(-((z - .36) / .18) ** 2)
    for start in (142, 664):
        strip = np.s_[start:start + STILE_WIDTH]
        grain = plank[strip, :, 0].T
        cut = height[strip].T
        fleck = np.clip(.47 + 2.1 * (grain - .29) + 38 * (cut - cut.mean()), 0., 1.)
        width = 6. + 9. * fleck + 4. * handle + 5. * foot
        rim = np.exp(-((u - 44.) / width) ** 2) * (.61 + .46 * fleck)
        heart = np.array([.88, .427, .144]) * (.78 + .53 * grain[..., None])
        colors.append(_mix(color[strip].transpose(1, 0, 2), heart, rim))
        heights.append(cut * .65)
        finishes.append(.48 + .15 * grain - .21 * rim)
    normal = _normal(np.concatenate(heights, axis=1), (3.4 * OAK_WIDTH / 1024, 3.4))
    return (_write("joinery_diff", np.concatenate(colors, axis=1)),
            _write("joinery_rough", np.concatenate(finishes, axis=1)),
            _write("joinery_nor_gl", normal))


def _trim():
    grain = _scan("grey_plaster")[::2, ::2, 1] - .5
    colors, roughness, metal = zip(*TRIM.values())

    def blocks(data):
        data = np.asarray(data, np.float32).reshape(4, 4, -1)
        return np.repeat(np.repeat(data, 128, axis=0), 128, axis=1)

    return (_write("trim_diff", blocks(colors) * ((1. + grain * .84) / 255.)[..., None]),
            _write("trim_rough", blocks(roughness)[..., 0] + grain * .37),
            _write("trim_metal", blocks(metal)[..., 0]))


def _windows():
    # Three different illuminants behind the sash. No painted mullions.
    t = (np.arange(128, dtype=np.float32) + .5) / 128
    v, u = t[:, None], t[None, :]
    lamps = []
    for x, color in ((.68, (1., .609, .207)), (.13, (.89, .456, .15)),
                     (.39, (.583, .32, .112))):
        falloff = .56 + .48 * np.exp(-((u - x) ** 2 + (v - .32) ** 2) * 2.7)
        lamps.append(falloff[..., None] * np.asarray(color, np.float32))
    return _write("windows_emission", np.concatenate(lamps, axis=1))


def _interior():
    # Light falls across the reveal behind the doors. The wood, stone and
    # steps never emit. Their bounce is supplied by the static lighting bake.
    x = ((np.arange(96, dtype=np.float32) + .5) / 96 - .5) * .36
    z = (np.arange(512, dtype=np.float32)[:, None] + .5) / 512
    # The strongest light is low and just left of the gap. A dimmer patch
    # behind the lock rail and shading from the lintel break up the long slit.
    center = -.004 + .007 * z + .003 * np.sin(15. * z)
    falloff = np.exp(-((x - center) / .020) ** 2)
    light = (.81 + .18 * np.exp(-((z - .10) / .15) ** 2)
             + .105 * np.exp(-((z - .65) / .16) ** 2)
             - .175 * np.exp(-((z - .414) / .052) ** 2)
             - .105 * np.exp(-((z - .845) / .07) ** 2) - .13 * z ** 10)
    core = np.array([1., .532, .11], np.float32)
    glow = _mix(np.array([.60, .244, .048], np.float32), core, falloff)
    return _write("reveal_emission", glow * light[..., None])


def _material(name, color, rough, normal=None, metal=0., emission=None):
    m = bpy.data.materials.new("Yard_" + name)
    tree = m.node_tree
    shader = tree.nodes["Principled BSDF"]

    def connect(label, value, row):
        if not isinstance(value, Path):
            shader.inputs[label].default_value = (*value, 1.) if isinstance(value, tuple) else value
            return
        image = bpy.data.images.load(str(value), check_existing=False)
        image.filepath = str(value)
        image.colorspace_settings.name = "sRGB" if label in {"Base Color", "Emission Color"} else "Non-Color"
        node = tree.nodes.new("ShaderNodeTexImage")
        node.image = image
        node.location = (-820, 300 - 300 * row)
        output = node.outputs["Color"]
        if label == "Normal":
            tangent = tree.nodes.new("ShaderNodeNormalMap")
            tangent.space = "TANGENT"
            tangent.location = (-470, -550)
            tree.links.new(output, tangent.inputs["Color"])
            output = tangent.outputs["Normal"]
        tree.links.new(output, shader.inputs[label])

    connect("Base Color", color, 0)
    connect("Roughness", rough, 1)
    if normal is not None:
        connect("Normal", normal, 2)
    connect("Metallic", metal, 3)
    if emission:
        connect("Emission Color", emission[0], 4)
        connect("Emission Strength", emission[1], 5)
    return m


def palette():
    YARD.mkdir(parents=True, exist_ok=True)
    color, rough, metal = _trim()
    return {
        "wall": _material("Limewash", *_wall()),
        "stone": _material("Limestone", *_stone()),
        "wood": _material("Oak", *_wood()),
        "trim": _material("Details", color, rough, metal=metal),
        "slit": _material("Lamplight", (.32, .076, .009), .54, emission=(_interior(), 3.65)),
        "room": _material("Windows", (.07, .043, .02), .24, metal=.12, emission=(_windows(), 2.25)),
        "steel": _material("RoofZinc", (.054, .065, .078), .5, metal=.57),
    }

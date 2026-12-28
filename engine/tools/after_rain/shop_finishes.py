"""Surface wear shared by the roadster and the old timber workshop."""
from functools import partial
from math import cos, sin

import numpy as np
from PIL import Image, ImageDraw, ImageFilter


def periodic_noise(rng, size, columns, rows=None):
    """Bicubic noise with a periodic two-cell border for tiled surfaces."""
    rows = rows or columns
    cells = rng.normal(0, 1, (rows, columns)).astype(np.float32)
    field = Image.fromarray(np.pad(cells, 2, mode="wrap"))
    return np.asarray(field.resize((size, size), Image.Resampling.BICUBIC,
                                   box=(2, 2, columns + 2, rows + 2)))


def emboss(normal, height):
    """Apply a height gradient to signed tangent-space normals in place."""
    dy, dx = np.gradient(height)
    normal[..., 0] -= dx
    normal[..., 1] += dy
    normal /= np.maximum(.001, np.linalg.norm(normal, axis=2, keepdims=True))


def road_rubber(tag, color, normal):
    """Road grit and water darken the contact band and interrupt its sheen."""
    size = len(color)
    rng = np.random.default_rng(1533 if tag == "tread" else 1535)
    noise = partial(periodic_noise, rng, size)
    grain = noise(314)
    broad = noise(17)
    road = .56 * noise(59) + .44 * broad
    worn = noise(11, 195)
    dust = np.clip((road + .52 * grain - .34) * .87, 0., 1.)
    sand = np.clip((.46 * broad + grain - 1.29) * 1.38, 0., 1.)
    drops = np.clip((noise(157) - 1.43) * 1.75, 0., 1.)
    if tag == "tread":
        # U follows the tyre circumference. The crown straddles V = 0.
        v = np.arange(size, dtype=np.float32)[:, None] / size
        shoulder = np.minimum(v, 1 - v) * .24
        wet = np.clip((.051 - shoulder) * 48 + .24 * broad + .09 * worn, 0., 1.)
        color += [.092, .095, .112]
        color += (.011 * worn)[..., None]
    else:
        wet = np.clip(.174 + .22 * broad + .15 * road, 0., 1.)
        color += [.063, .069, .083]
    wet = np.clip(wet + .91 * drops - .59 * dust - .4 * sand, 0., 1.)
    color *= 1 - (.165 * wet)[..., None]
    color += (.12 * dust + .23 * sand)[..., None] * [1., .779, .491]
    emboss(normal, (.078 * grain + .04 * worn + .59 * sand + .62 * drops) * 1.04)
    return np.clip(.53 - .287 * wet + .087 * grain + .113 * dust + .04 * worn, .17, .76)


def burnish(tag, color, normal, roughness, metal):
    """Small clusters of tool scratches cut through oxidised castings."""
    size = len(color)
    rng = np.random.default_rng(917 if tag == "alloy" else 925)
    noise = partial(periodic_noise, rng, size)
    grit = noise(210)
    exposed = .43 * noise(43) + .53 * noise(39, 175)
    oil = np.clip(.64 * noise(13) + .18 * grit - .54, 0., 1.)
    lines = Image.new("L", (size, size))
    tool = ImageDraw.Draw(lines)
    for _ in range(154):
        x, y = rng.uniform(0, size, 2)
        angle = rng.normal(0, .28)
        for _ in range(rng.integers(2, 9)):
            u, v = x + rng.normal(0, 8), y + rng.normal(0, 5)
            length = rng.uniform(8., 74.)
            tool.line((u, v, u + cos(angle) * length, v + sin(angle) * length),
                      fill=int(rng.uniform(82, 254)), width=int(rng.integers(1, 5)))
    scratches = np.asarray(lines.filter(ImageFilter.GaussianBlur(.65)), np.float32) / 255
    bare = np.clip((exposed + .46 * grit - .96) * .66 + scratches * 1.18, 0., 1.)
    if tag == "alloy":
        color = color * 1.04 + [.103, .125, .154]
        roughness = .82 * roughness + .051 * grit
    else:
        color = color * 1.14 + [.13, .152, .181]
        roughness = .91 * roughness + .04 * grit
    metal_tint = np.array([.712, .695, .649], np.float32)
    color += (metal_tint - color) * (.82 * bare)[..., None]
    color *= 1 - (.32 * oil)[..., None]
    metal = (metal + (.94 - metal) * bare) * (1 - .35 * oil)
    emboss(normal, (.065 * grit - .21 * scratches + .103 * bare) * .96)
    return color, np.clip(roughness - .16 * bare - .13 * oil, .19, .67), metal


def weather_door(color, normal):
    """Expose oak along rail edges and stave joints in the door's local UVs."""
    size = len(color)
    noise = partial(periodic_noise, np.random.default_rng(5761), size)
    x = (np.arange(size, dtype=np.float32) / size - 1) * 1.53
    z = (1. - np.arange(size, dtype=np.float32)[:, None] / size) * 1.53
    rails = np.minimum.reduce([abs(z - t) for t in (.016, .151, .187, .844, .884, 1.025)])
    seam = abs((x + 1.437 + .07405) % .1481 - .07405)
    rails = np.clip(1 - rails / .032, 0., 1.)
    edge = rails + np.clip(1 - seam / .013, 0., 1.) * np.clip((.87 - z) * 80, 0., 1.)
    grain = noise(628, 41)
    cracks = noise(226, 130)
    broken = noise(46)
    pore = np.abs(normal[..., 0] - .5) + np.abs(normal[..., 1] - .5)
    wear = 1.21 * edge + .35 * grain + .39 * cracks + .24 * broken + 1.8 * pore
    exposed = np.clip((color[..., 0] - .21) * 2.05, 0., 1.)
    scuff = np.clip(.94 * np.clip((wear - 1) * 2.7, 0., 1.) + .76 * exposed, 0., 1.)
    oak = np.array([.711, .444, .226], np.float32) * (.94 + .12 * grain + .08 * cracks)[..., None]
    np.minimum(color, 1., out=color)
    color *= [1.35, 1.24, 1.17]
    color += (oak - color) * scuff[..., None]
    wet = np.clip(.58 + .28 * noise(84, 9) + .16 * broken - scuff, 0., 1.)
    return np.clip(.495 - .235 * wet + .16 * scuff + .072 * cracks, .18, .77)

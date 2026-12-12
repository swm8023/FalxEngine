"""Folded and sealed tea envelopes for the university desk.

The source is an open, nearly coplanar double wall. A single closed shell
keeps the back of each fold out of the label and has six separate UV1 islands.
"""

import numpy as np
from ue_import_office import fields, uid
from ue_office_mesh import combine, sheet


def smooth(x):
    t = np.clip(x, 0.0, 1.0)
    return t * t * (3.0 - 2.0 * t)


def envelope(x, v, z):
    """Pinched gussets, rolled upper fold and crinkles near the sealed corners."""
    a = np.abs(x)
    bottom = 1.0 - smooth(v / 0.06)
    top = smooth((v - 0.756) / 0.18)
    pinch = smooth((v - 0.851) / 0.085)
    edge = a**8
    crease = np.exp(-(((a - 0.865 + v * 0.05) / 0.057) ** 2))
    ripples = np.sin(25 * x + 7 * v) + 0.6 * np.cos(57 * x - 22 * v)
    crinkle = (0.00076 + 0.00074 * np.cos(3 * x - 7 * v)) * ripples
    crinkle += 0.00067 * np.sin(17 * x + 3 * np.sin(v * 8)) + 0.0003 * np.sin(37 * x + v * 21)
    crinkle *= (0.35 + 0.65 * a) * (1.0 - bottom) * (1.0 - 0.88 * top)
    half = 0.0288 + 0.0023 * np.sin(v * 6.4)
    half *= 1.0 - 0.13 * bottom - 0.11 * edge
    half -= crease * 0.0015 * (1.0 - bottom)
    half = (half + crinkle) * (1.0 - pinch) + pinch * (0.00175 + 0.00013 * np.sin(54 * x))
    bend = 0.006 * np.sin(v * 4.7) * np.sin(2.7 * x) + 0.002 * x * v
    # Rounded overlap at the upper end. The two walls share an edge only
    # with the gussets, never with one another.
    bend += 0.005 * top - 0.014 * smooth((v - 0.926) / 0.066)
    bend += 0.001 * np.sin(x * 8.3) * top
    side_indent = 0.0086 * (1.0 - z * z) * (1.0 - top) * edge * (1.0 - bottom)
    X = x * (0.106 + 0.004 * top - 0.003 * bottom - side_indent) + 0.0018 * v * np.sin(5 * v)
    Y = 0.389 * v + (0.0016 * np.sin(7 * x) + 0.001 * x + 0.00055 * np.sin(36 * x)) * top
    Z = bend + z * half
    return np.stack([X, Y, Z], axis=-1)


def packet(stock=False):
    # Increase sampling in the gusset and at the strip where the two faces meet.
    across = np.linspace(0, 1, 49)
    height = np.r_[np.linspace(0, 0.8, 37)[:-1], np.linspace(0.8, 1.0, 25)]
    depth = np.linspace(0, 1, 11)
    printed = []
    folded = []
    for side in (-1, 1):
        u, v = np.meshgrid(across, height)
        x = 2 * u - 1.0
        p = envelope(x, v, np.full_like(v, side))
        # Leave unprinted paper around the crimp. Front and back are
        # oriented independently to keep the ink readable from both sides.
        tex = (0.5 + 0.491 * side * x, np.clip(0.994 - v * 1.082, 0.007, 0.993))
        rect = (0.011 if side < 0 else 0.416, 0.012, 0.387, 0.838)
        if stock:
            k = int(np.searchsorted(height, 0.90))
            printed.append(
                sheet(
                    p[: k + 1], tuple(a[: k + 1] for a in tex), (u[: k + 1], v[: k + 1]), rect, [0, 0, side]
                )
            )
            folded.append(
                sheet(p[k:], (0.17 + 0.52 * u[k:], 0.985 - v[k:] * 0.95), (u[k:], v[k:]), rect, [0, 0, side])
            )
        else:
            printed.append(sheet(p, tex, (u, v), rect, [0, 0, side]))

        u, v = np.meshgrid(depth, height)
        p = envelope(np.full_like(v, side), v, 2 * u - 1.0)
        rect = (0.821 if side < 0 else 0.914, 0.012, 0.075, 0.838)
        tex = (
            (0.5 + 0.2 * side + 0.142 * u, 0.02 + 0.95 * v) if stock else (0.004 + 0.007 * u, 0.01 + 0.98 * v)
        )
        folded.append(sheet(p, tex, (u, v), rect, [side, 0, 0]))

        u, v = np.meshgrid(across, depth)
        p = envelope(2 * u - 1.0, np.full_like(v, float(side > 0)), 2 * v - 1.0)
        rect = (0.011 if side < 0 else 0.416, 0.87, 0.387, 0.113)
        tex = (0.25 + 0.52 * u, 0.52 + 0.16 * v) if stock else (0.01 + 0.98 * u, 0.004 + 0.003 * v)
        folded.append(sheet(p, tex, (u, v), rect, [0, side, 0]))
    return [combine(printed), combine(folded)] if stock else [combine(printed + folded)]


def wrappers(assets, stock=False):
    """Three independent print regions on one sheet."""
    ids = []
    if stock:
        paper = {
            "uid": uid("print/kraft"),
            "base_color": [0.52, 0.49, 0.45, 1.0],
            "metallic": 0.0,
            "roughness": 0.895,
            "base_color_texture": uid("detail/kraft"),
            "sheen": 0.06,
            "translucency": 0.11,
        }
        (assets / "materials/kraft.material.toml").write_text(fields(paper), encoding="utf8")
    for i, key in enumerate(("ceylon", "earl_grey", "assam")):
        mat = uid("print/" + key)
        surface = {
            "uid": mat,
            "base_color": [0.78, 0.73, 0.65, 1.0],
            "metallic": 0.0,
            "roughness": 0.8,
            "base_color_texture": uid("detail/teas"),
            "uv_transform": [1.0 / 3, 1.0, i / 3, 0.0],
            "sheen": 0.06,
            "translucency": 0.165,
        }
        (assets / f"materials/{key}.material.toml").write_text(fields(surface), encoding="utf8")
        ids.append([mat, paper["uid"]] if stock else [mat])
    return ids


def place_on_tray(item):
    # Tray bottom and top are 7.7 mm and 19.45 mm above the desk.
    # The exported fourth packet occupied the teapot handle. Stand all
    # four up next to one another, clear of the bottle and the toy.
    stock = {
        "SM_Coffeeshop_BagHZ008": (-5.619, 5.027, 0.816, 1.022),
        "SM_Coffeeshop_BagHZ9": (-5.68, 5.034, 0.72, 0.968),
        "SM_Coffeeshop_BagHZ10": (-5.558, 5.022, 0.853, 0.989),
        "SM_Coffeeshop_BagHZ11": (-5.747, 5.05, 0.685, 1.01),
    }
    name = item["name"]
    if name in stock:
        x, z, yaw, height = stock[name]
        item["scale"][1] *= height
        item["rotation"] = [0.0, yaw, 0.0]
        item["position"] = [x, 0.79276, z]
    elif name == "SM_Coffeeshop_Bottle002":
        item["position"] = [-5.859, 0.79271, 5.012]
    elif name == "SM_Toy001":
        item["position"][2] -= 0.017
    elif name in (
        "SM_Beckland_SouthRestaurant01a_Decoration05e",
        "SM_Beckland_SouthRestaurant01a_Decoration05e2",
    ):
        item["position"][1] -= 0.00765
    elif name == "SM_Divination_Club_Book3" and item["id"] == 573:
        item["position"][1] -= 0.005
    elif name == "SM_Pirate_School_PotionRoom_Kerosene":
        item["position"][1] -= 0.001
    elif name.startswith("SM_Beckland_Fool_Church_Candle_001_B") or item["id"] in (255, 633, 634, 635):
        item["position"][1] -= 0.00765


BOTTLE_MAPS = {
    "cordial_glass": None,
    "cordial_seal": None,
    "cordial_stopper": None,
    "cordial_label": "cordial",
}


def cordial(assets, path):
    """Turn the blown glass and its ferrule around the original centre line."""
    from ue_office_detail import variant_source
    from ue_office_mesh import write_mesh
    from ue_office_porcelain import curve, turned

    body = [
        (0.04, 9.0),
        (33.0, 8.0),
        (59.0, 3.0),
        (65.0, 0.12),
        (69.0, 0.12),
        (72.6, 2.0),
        (75.1, 8.0),
        (75.85, 17.0),
        (78.2, 62.0),
        (84.0, 155.0),
        (90.0, 269.0),
        (91.4, 330.0),
        (90.1, 351.0),
        (86.0, 365.0),
        (75.0, 380.0),
        (55.0, 391.7),
        (38.0, 400.1),
        (31.0, 408.0),
        (30.6, 414.3),
        (33.9, 418.0),
        (37.4, 421.7),
        (38.5, 425.8),
        (38.5, 442.0),
        (37.25, 446.5),
        (34.0, 448.0),
        (29.0, 448.0),
        (27.0, 446.5),
        (26.4, 440.0),
        (26.0, 410.0),
    ]
    collar = [
        (31.0, 409.6),
        (31.9, 409.7),
        (32.4, 410.2),
        (31.64, 411.4),
        (31.5, 414.6),
        (34.0, 417.4),
        (34.1, 418.1),
        (33.75, 418.53),
        (32.2, 418.17),
    ]
    stopper = [
        (26.0, 430.0),
        (27.0, 448.0),
        (29.5, 451.0),
        (31.0, 453.9),
        (31.4, 469.0),
        (30.9, 471.0),
        (29.0, 472.3),
        (25.0, 472.6),
        (0.06, 472.6),
    ]

    def vessel(profile, chart):
        values = [(r, h, i / (len(profile) - 1)) for i, (r, h) in enumerate(profile)]
        return turned((0.0, 0.0, 0.0), values, [(len(values) - 1, 0.0, 1.0)], chart, 96)

    glass = vessel(body, (0.012, 0.012, 0.537, 0.976))
    neck = vessel(collar, (0.569, 0.687, 0.415, 0.081))
    cork = vessel(stopper, (0.569, 0.795, 0.415, 0.193))
    # Sample the actual tapered glass curve under the paper. Offset only
    # along the local radius and leave a tiny lifted corner at the seam.
    u, v = np.meshgrid(np.linspace(0, 1, 53), np.linspace(0, 1, 49))
    y = 303.0 - v * 214.0
    profile = curve(body[:13], 4)
    radius = np.interp(y, profile[:, 1], profile[:, 0]) + 0.43
    radius += 0.094 * np.sin(25 * u + 2 * v) + 0.72 * np.exp(-11.0 * u - 16.0 * v)
    angle = -0.62 + (0.5 - u) * 1.627
    p = np.stack([radius * np.cos(angle), y, radius * np.sin(angle)], axis=-1) * 0.001
    label = sheet(p, (u, v), (u, v), (0.569, 0.012, 0.415, 0.651))
    write_mesh(path, [glass, neck, cork, label])
    surfaces = {
        "cordial_glass": {
            "base_color": [0.065, 0.245, 0.102, 1.0],
            "roughness": 0.121,
            "metallic": 0.0,
            "alpha_mode": "blend",
            "transmission": {
                "amount": 0.965,
                "ior": 1.517,
                "thickness": 0.085,
                "attenuation_distance": 0.094,
            },
        },
        "cordial_seal": {"base_color": [0.44, 0.195, 0.044, 1.0], "roughness": 0.241, "metallic": 0.937},
        "cordial_stopper": {
            "base_color": [0.315, 0.153, 0.053, 1.0],
            "metallic": 0.0,
            "roughness": 0.842,
            "detail": {
                "texture": uid("detail/calf"),
                "tiling": 2.0,
                "albedo": 0.76,
                "roughness": -0.1,
                "normal": 0.24,
            },
        },
        "cordial_label": {
            "base_color": [0.72, 0.68, 0.58, 1.0],
            "metallic": 0.0,
            "roughness": 0.688,
            "base_color_texture": uid("detail/cordial"),
            "sheen": 0.05,
            "double_sided": True,
        },
    }
    ids = []
    for name, values in surfaces.items():
        mat = uid("pantry/" + name)
        (assets / f"materials/{name}.material.toml").write_text(
            variant_source(dict(uid=mat, **values)), encoding="utf8"
        )
        ids.append(mat)
    return ids

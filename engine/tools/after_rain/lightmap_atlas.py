"""Prepare exported UV1 receivers, filter linear passes and fill atlas gutters."""
import math
import sys

import numpy as np
from PIL import Image

from alley_uv import components
from common import TOOLS

sys.path.insert(1, str(TOOLS))
from ue_office_atlas import atlas_layout
from ue_office_occlusion import geometry

# Atlas positions in 2048px reference space. Several projected UV1 sets are
# tall and narrow. Pack the occupied rectangles, checking the *actual* UVs
# on every export. Falx still requires the entire 0..1 transform to fit.
FIXED = {
    "street": {
        "floor_01_main_02": (2032, 8, 8),
        "shop_wall": (1120, 800, 8),
        "shop_sill_static": (560, 1480, 1376),
        "water_manhole_cover": (432, 1608, 8),
        "shop_door_static": (432, 1608, 456),
        "ph_gate_boards": (432, 1608, 904),
        "modular_factory_facade_brick_doors": (800, 800, 1168),
    },
    "west": {
        "modular_urban_apartments_facade_building_01": (2032, 8, 8),
        "modular_urban_apartments_facade_trim_01": (608, 1432, 8),
        "modular_urban_apartments_facade_objects": (608, 1432, 632),
        "raw_plank_wall": (608, 1432, 1256),
    },
    "east": {"modular_factory_facade_brick_worldspace_building_01": (2032, 8, 8)},
    "workshop": {
        "shop_floor": (1032, 8, 8),
        "shop_oldwood": (1024, 512, 8),
        "shop_green": (600, 1344, 8),
        "shop_enamel": (456, 1424, 632),
        "shop_frames": (976, 8, 1064),
        "shop_bench": (976, 760, 1064),
        "shop_peg": (624, 1416, 1112),
    },
}
# Smaller pieces can use ordinary square shelf packing. Weights are relative
# *linear* sizes, chosen for proximity to the lens and the chart density.
WEIGHTS = {
    "yard": dict(yard_limewash=12, yard_limestone=9, yard_oak=9, grey_plaster=6,
                 modular_factory_facade_garage=7),
}
PAGES = (*FIXED, *WEIGHTS)


def layout(page, size, available):
    if page in FIXED:
        result = {}
        for name, rect in FIXED[page].items():
            # An exported light owns the unsuffixed key when present.
            if name == "shop_sill_static" and name not in available:
                name = "shop_sill"
            if name in available:
                result[name] = tuple(round(c * size / 2048) for c in rect)
        return result
    areas = {k: weight ** 2 for k, weight in WEIGHTS[page].items() if k in available}
    packed = atlas_layout(areas, size, max(2, size // 256)) if areas else {}
    return {k: (round(u * size), round(x * size), round(y * size)) for k, (u, _, x, y) in packed.items()}


def to_blender(values):
    xyz = values[:, [0, 2, 1]].copy()
    xyz[:, 1] *= -1
    return xyz


def bake_charts(texels, faces):
    """Give thin bevels a sample even when they lie between two rows.

    Move only the bake sample grid, by at most half a texel along the
    narrow axis. Retain the exported UV1 and its mapping in the engine.
    Rejoin split vertices at UV0 seams before computing each island.
    """
    _, ids = np.unique(texels, axis=0, return_inverse=True)
    chart = components(ids[faces], len(ids))[ids]
    lo = np.full_like(texels, np.inf)
    hi = -lo
    np.minimum.at(lo, chart, texels)
    np.maximum.at(hi, chart, texels)
    extent = hi[chart] - lo[chart]
    center = (hi[chart] + lo[chart]) * .5
    samples = texels + np.where(extent < 1.5, np.floor(center) + .5 - center, 0.)
    # Each island in alley_uv is packed as a rectangle. Reserve all texel
    # centres in reach of a bilinear tap, including the original UV border.
    roots = np.unique(chart)
    bounds = np.column_stack((np.floor(lo[roots] - .5), np.ceil(hi[roots] + .5)))
    return samples, bounds.astype(np.int32)


def prepare(page, size, records, root):
    """Use the same triangle indices for UV1 and the split shading normals."""
    static = {m["name"]: m for m in records if not m["dynamic"]}
    positions, normals, faces, uvs = [], [], [], []
    offset = 0
    bounds = {}
    used = np.zeros((size, size), bool)
    for name, (side, x, y) in layout(page, size, static).items():
        path = root / "input/models" / (name + ".glb")
        # The alley exporter merges static objects by material. Two separate
        # primitives with independent 0..1 unwraps cannot share one chart.
        (p, f, uv), = geometry(path, "TEXCOORD_1")
        (_, _, n), = geometry(path, "NORMAL")
        if (uv is None or n is None or len(f) != static[name]["triangles"]
                or not np.isfinite(uv).all() or uv.min() < 0 or uv.max() > 1):
            raise ValueError(f"Invalid static mesh or missing UV1: {name}")
        texels, support = bake_charts(uv * side, f)
        width, height = map(math.ceil, texels.max(axis=0))
        pad = max(2, size // 512)
        x0, y0, x1, y1 = x - pad, y - pad, x + width + pad, y + height + pad
        if (min(x0, y0) < 0 or max(x1, y1, x + side, y + side) > size
                or used[y0:y1, x0:x1].any()):
            raise ValueError(f"Insufficient gutter on page {page}: {name}")
        used[y0:y1, x0:x1] = True
        bounds[name] = dict(rect=[x0, y0, x1, y1], uv_transform=[side / size, side / size, x / size, y / size],
                            support=(support + pad).tolist())
        positions.append(to_blender(p))
        normals.append(to_blender(n))
        faces.append(f.astype(np.int32) + offset)
        # Both the PNG and Falx sample top-left. Flip once here for Cycles
        # and flip the baked image rows back in lightmap_cycles.py.
        texels[:, 0] += x
        texels[:, 1] = size - y - texels[:, 1]
        uvs.append(texels[f.ravel()] / size)
        offset += len(p)
    if bounds:
        np.savez(root / "receivers.npz", positions=np.concatenate(positions), normals=np.concatenate(normals),
                 faces=np.concatenate(faces), uv=np.concatenate(uvs))
    return bounds


def smooth(values, valid, visibility, step=1, skylight=None, islands=None):
    """Dilated binomial kernel on one surface, in linear space.

    Every intervening texel must be covered. Keep the fine contact mask as
    an edge guide at all radii, so a wider filter cannot jump across trim
    or an empty gutter into the light on another side of the same wall.
    """
    h, w = valid.shape
    source = np.pad(values, ((step, step), (step, step), (0, 0)))
    mask = np.pad(valid, step)
    labels = np.pad(islands, step) if islands is not None else None
    ao = np.pad(visibility, step)
    sky = np.pad(skylight, step) if skylight is not None else None
    result, total = values * 4., np.full(valid.shape, 4., np.float32)
    for dy in (-1, 0, 1):
        for dx in (-1, 0, 1):
            if dx == dy == 0:
                continue
            weight = np.full(valid.shape, 2 if dx == 0 or dy == 0 else 1, np.float32)
            edge = np.zeros_like(weight)
            for distance in range(1, step + 1):
                x, y = step + dx * distance, step + dy * distance
                region = np.s_[y:y+h, x:x+w]
                weight *= mask[region]
                if labels is not None:
                    weight *= labels[region] == islands
                np.maximum(edge, np.abs(ao[region] - visibility), out=edge)
            cost = (edge * 7) ** 2
            if sky is not None:
                cost += ((sky[region] - skylight) * 24) ** 2
            weight /= 1 + cost
            total += weight
            result += source[region] * weight[:, :, None]
    return result / total[:, :, None]


def dilate(values, valid, margin=4, islands=None):
    """Extend each island's edge *after* filtering. Black is valid shadow."""
    filled = valid.copy()
    h, w = filled.shape
    for _ in range(margin):
        mask = np.pad(filled, 1)
        # Use one unmodified frontier at each distance. Axis neighbours
        # take priority over diagonal ones where two islands almost touch.
        for dy, dx in ((0, 1), (0, -1), (1, 0), (-1, 0), (1, 1), (1, -1), (-1, 1), (-1, -1)):
            source = mask[1+dy:1+dy+h, 1+dx:1+dx+w]
            y, x = np.nonzero(source & ~filled)
            if islands is not None:
                # When two edges share a narrow gutter, nearest *covered*
                # texel can be on the wrong side. UV1 decides ownership.
                keep = (islands[y, x] == 0) | (islands[y, x] == islands[y + dy, x + dx])
                y, x = y[keep], x[keep]
            values[y, x] = values[y + dy, x + dx]
            filled[y, x] = True
    return filled


def encode(bounce, sky, contact, valid, bounce_off=None, support=()):
    """Encode sqrt((E/pi)/scale) in RGB, independent linear visibility in A."""
    if not valid.any():
        raise ValueError("Empty receiver")
    islands = None
    if len(support) > 1:
        islands = np.zeros(valid.shape, dtype=np.int32)
        for i, (x, y, right, bottom) in enumerate(support, 1):
            islands[y:bottom, x:right] = i
    indirect = bounce if bounce_off is None else np.dstack((bounce, bounce_off))
    data = np.dstack((indirect, sky, contact)).astype(np.float32)
    if not np.all(np.isfinite(data)):
        raise ValueError("Non-finite lightmap input")
    np.maximum(data, 0., out=data)
    # Smooth secondary hits over a wider area than sky contact edges.
    mean = smooth(data, valid, data[:, :, -1], islands=islands)
    indirect = mean[:, :, :-4]
    visibility = np.clip(mean[:, :, -1], 0., 1.)
    sky_guide = mean[:, :, -3]
    for step in (1, 2, 4):
        indirect = smooth(indirect, valid, visibility, step, sky_guide, islands)
    if bounce_off is not None:
        # Shared geometry, colour and sky. Turning on emitters cannot
        # subtract energy. Pool inverted Monte Carlo estimates so the
        # opposite wall cannot brighten when the shop lights go out.
        on, off = np.split(indirect, 2, axis=-1)
        mid = (on + off) * .5
        np.maximum(on, mid, out=on)
        np.minimum(off, mid, out=off)
    sky = mean[:, :, -4:-1]
    for channels in np.split(indirect, indirect.shape[-1] // 3, axis=-1):
        channels += sky
    rgb = np.sqrt(indirect)
    peak = max(float(rgb[valid].max()), .001)
    encoded = np.empty((*valid.shape, rgb.shape[-1] + 1), np.uint8)
    encoded[:, :, :-1] = np.clip(np.rint(rgb * (255. / peak)), 0, 255).astype(np.uint8)
    encoded[:, :, -1] = np.rint(visibility * 255).astype(np.uint8)
    encoded[~valid] = 0
    encoded[~valid, -1] = 255
    dilate(encoded, valid, islands=islands)
    return encoded, peak ** 2


def pack(path, passes, bounds):
    with np.load(passes) as data:
        bounce, sky, contact, valid = (data[key] for key in ("bounce", "sky", "contact", "valid"))
        off = data["bounce_off"] if "bounce_off" in data else None
    h, w = valid.shape
    pixels = np.zeros((h, w if off is None else 2 * w, 4), np.uint8)
    pixels[:, :, 3] = 255
    receivers = {}
    for name, chart in bounds.items():
        x0, y0, x1, y1 = chart["rect"]
        roi = np.s_[y0:y1, x0:x1]
        encoded, scale = encode(bounce[roi], sky[roi], contact[roi], valid[roi],
                                None if off is None else off[roi], chart.get("support", ()))
        pixels[roi] = encoded[:, :, [0, 1, 2, -1]]
        if off is not None:
            pixels[y0:y1, w+x0:w+x1] = encoded[:, :, 3:]
        receivers[name] = dict(uv_transform=chart["uv_transform"], scale=scale)
        print(f"{name}: {valid[roi].sum():,} texels, scale {scale:.5f}", flush=True)
    Image.fromarray(pixels).save(path, compress_level=6)
    return receivers

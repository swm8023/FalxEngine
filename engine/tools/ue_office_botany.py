"""Parametric flowers and fronds fitted to the exported office plants.

The UE cards supply the positions of the flowers and the spread of the palm.
Curved, opaque geometry keeps the silhouettes and the shadows independent
of the viewing angle. Atlas UVs sample the interior of each flat specimen.
"""

import math
from collections import defaultdict

import numpy as np
from PIL import Image
from ue_import_office import RAW, fields, uid
from ue_office_mesh import combine, sheet, write_mesh
from ue_office_occlusion import geometry

DAISY = "MI_Plant_Potted01_b_05"
PALM = "MI_BeckLand_TrainStationWC_PottedPlants"
UP = np.array([0.0, 1.0, 0.0])
MAPS = {
    "ray_florets": "botany",
    "disk_florets": "botany",
    "leaf_blades": "botany",
    "palm_fronds": "botany",
    "petioles": "botany",
}


def unit(v):
    return v / np.maximum(np.linalg.norm(v, axis=-1, keepdims=True), 1.0e-12)


def basis(axis):
    other = np.eye(3)[np.argmin(np.abs(axis))]
    x = unit(np.cross(axis, other))
    return x, np.cross(axis, x)


class Specimens:
    """Rows of two ray florets and two lanceolate leaves, photographed tip up."""

    def __init__(self, path):
        with Image.open(path) as src:
            data = np.asarray(src)
        h, w = data.shape[:2]
        self.borders = []
        for i in range(4):
            lo, hi = i * w // 4, (i + 1) * w // 4
            inside = data[:, lo:hi, 2] < 129
            y = np.where(inside.sum(1) > 0.026 * w)[0]
            if len(y) < 0.68 * h:
                raise ValueError("botany.png needs two golden petals and two green leaves on white")
            left = lo + np.argmax(inside[y], axis=1)
            right = hi - 1 - np.argmax(inside[y, ::-1], axis=1)
            self.borders.append((y / h, (left + right) * 0.5 / w, (right - left) * 0.5 / w))

    def uv(self, slot, t, s):
        y, center, width = self.borders[slot]
        v = y[-1] - (0.045 + 0.90 * t) * (y[-1] - y[0])
        return np.interp(v, y, center) + s * 0.82 * np.interp(v, y, width), v


def material_set(assets):
    # Separate thin, light-transmitting blades from opaque disk florets.
    profiles = {
        "ray_florets": ([1.0, 0.936, 0.88], 0.53, 0.56, 0.08),
        "leaf_blades": ([0.52, 0.64, 0.47], 0.52, 0.46, 0.065),
        "palm_fronds": ([0.61, 0.67, 0.61], 0.49, 0.5, 0.052),
        "petioles": ([0.52, 0.51, 0.37], 0.72, 0.122, 0.0),
        "disk_florets": ([0.105, 0.063, 0.025], 0.75, 0.04, 0.035),
    }
    result = {}
    for name, (tint, rough, transmit, sheen) in profiles.items():
        key = uid("botany/" + name)
        prop = {
            "uid": key,
            "base_color": tint + [1.0],
            "base_color_texture": uid("detail/botany"),
            "roughness": rough,
            "metallic": 0.0,
            "translucency": transmit,
            "sheen": sheen,
            "double_sided": True,
        }
        (assets / "materials" / (name + ".material.toml")).write_text(fields(prop), encoding="utf8")
        result[name] = key
    return result


def group(parts, lo, hi, across):
    """Pack a distinct rectangle per curved surface with space for filtering."""
    bands = math.ceil(len(parts) / across)
    scale = np.array([1 / across, (hi - lo) / bands])
    for k, part in enumerate(parts):
        origin = np.array([k % across, k // across])
        part[4][:] = (origin + 0.079 + 0.842 * part[4]) * scale + [0.0, lo]
    return combine(parts)


def grid(m, n):
    return np.meshgrid(np.linspace(0.0, 1.0, m + 1), np.linspace(-1.0, 1.0, n + 1), indexing="ij")


def stem(centers, radius, axis, scan):
    tangent = unit(np.gradient(centers, axis=0))
    side = unit(np.cross(tangent, axis))
    up = np.cross(side, tangent)
    t, s = grid(len(centers) - 1, 9)
    theta = np.pi * s[:, :, None]
    around = side[:, None, :] * np.cos(theta) + up[:, None, :] * np.sin(theta)
    pos = centers[:, None, :] + radius[:, None, None] * around
    return sheet(pos, scan.uv(3, t * 0.61 + 0.12, s * 0.84), (t, (s + 1.0) * 0.5), (0, 0, 1, 1), wrap=True)


def blade(o, ray, axis, length, width, slot, scan, rng, *, palm=False):
    """A folded leaf or a cupped ray floret, growing along a bent midrib."""
    ray = unit(ray)
    side = unit(np.cross(axis, ray))
    normal = np.cross(ray, side)
    petal = slot < 2
    t, s = grid(12 if palm else 18, 4 if palm else 8)
    twist = rng.uniform(-0.42, 0.42)
    sag = rng.uniform(0.16, 0.46) if palm else rng.uniform(0.06, 0.36) if petal else rng.uniform(0.14, 0.55)
    arch = rng.uniform(0.04, 0.27)
    if petal:
        # Broaden at the tip with a tiny cleft and a soft scalloped edge.
        envelope = 0.09 + 0.91 * np.sin(np.pi * t**1.47) ** 0.56
        t = t * (1.0 - 0.046 * t**8 * np.exp(-18 * s * s))
    else:
        envelope = 0.023 + 0.977 * np.sin(np.pi * t**0.87) ** 0.84
        if not palm:
            envelope *= 1.0 - 0.043 * np.cos(14.0 * np.pi * t)
    angle = twist * t
    half = width * envelope
    x = s * half
    ridge = (
        half * (0.26 * s * s + 0.18 * abs(s) - 0.075 * np.cos(s * 2 * np.pi))
        if petal
        else half * (0.26 * abs(s) + 0.02 * np.cos(14 * t))
    )
    h = length * (arch * t - (arch * 0.68 + sag) * t * t)
    sway = length * twist * 0.21 * t * t
    pos = (
        o
        + (length * t)[..., None] * ray
        + (sway + x * np.cos(angle) - ridge * np.sin(angle))[..., None] * side
        + (h + x * np.sin(angle) + ridge * np.cos(angle))[..., None] * normal
    )
    return sheet(pos, scan.uv(slot, t, s), ((s + 1.0) * 0.5, t), (0, 0, 1, 1), normal)


def disk(o, axis, radius, scan):
    # Two interleaved spiral families form a slightly raised seed head.
    x, z = basis(axis)
    t, s = grid(32, 108)
    theta = s * np.pi
    a = 0.012 + t * 1.82
    seeds = (0.5 + 0.5 * np.cos(13.0 * theta + 26.0 * a)) * (0.5 + 0.5 * np.cos(21.0 * theta - 20.0 * a))
    amp = 1.0 + 0.19 * seeds * np.sin(a)
    r = radius * np.sin(a) * amp
    pos = (
        o
        + (r * np.cos(theta))[..., None] * x
        + (r * np.sin(theta))[..., None] * z
        + (radius * 0.86 * np.cos(a) * amp)[..., None] * axis
    )
    return sheet(
        pos, scan.uv(1, 0.16 + 0.52 * seeds, 0.72 * s), ((s + 1.0) * 0.5, t), (0, 0, 1, 1), axis, wrap=True
    )


def calyx(o, axis, size, scan):
    """Green involucre continuously joins the stem and the bases of the ray florets."""
    x, z = basis(axis)
    t, s = grid(8, 80)
    a = s * np.pi
    lobes = (0.5 + 0.5 * np.cos(8 * a)) ** 3
    radius = size * (0.021 + 0.141 * t + 0.174 * t**2.75 * lobes)
    h = size * (-0.16 + 0.125 * t - 0.063 * t**3 * lobes)
    points = (
        o + (radius * np.cos(a))[..., None] * x + (radius * np.sin(a))[..., None] * z + h[..., None] * axis
    )
    return sheet(
        points, scan.uv(3, t * 0.57 + 0.2, s * 0.82), ((s + 1.0) * 0.5, t), (0, 0, 1, 1), -axis, wrap=True
    )


def heads(source):
    """Find centers and orientation of the two source variants on the original atlas."""
    p, f, uv = geometry(source)[0]
    n = geometry(source, "NORMAL")[0][2]
    center = (np.minimum(abs(uv[:, 0] - 0.815), abs(uv[:, 0] - 0.921)) < 0.004) & (
        abs(uv[:, 1] - 0.95) < 0.004
    )
    groups = defaultdict(list)
    for idx in np.where(center)[0]:
        groups[tuple(np.round(p[idx], 5))].append(idx)
    if not groups:
        raise ValueError("Missing flower centers on the exported atlas")
    for pt, ids in sorted(groups.items()):
        tri = f[np.isin(f, ids).any(axis=1)]
        radius = np.linalg.norm(p[tri.ravel()] - pt, axis=1).max()
        pos = np.asarray(pt, float)
        normal = unit(n[ids].mean(0))
        # Two nearly coplanar cards at the crown occupied the same volume.
        # Give the smaller one room to open below the broad upper blossom.
        if np.linalg.norm(pos - [0.074, 0.536, 0.0]) < 0.01:
            pos += [-0.02, -0.038, 0.059]
            normal = unit(normal + [-0.23, 0.0, 0.44])
            radius *= 0.75
        elif np.linalg.norm(pos - [0.117, 0.555, 0.03]) < 0.01:
            pos += [0.007, 0.051, -0.007]
        yield pos, normal, float(radius)


def bouquet(flowers, scan):
    rng = np.random.default_rng(1744)
    stems, leaves, petals, centers, sepals = [], [], [], [], []
    for o, axis, extent in flowers:
        axis = unit(axis + 0.058 * UP)
        x, z = basis(axis)
        size = extent * 0.67
        o = o + axis * size * 0.047
        centers.append(disk(o, axis, size * 0.239, scan))
        sepals.append(calyx(o, axis, size, scan))
        count = int(rng.integers(14, 19))
        offset = rng.uniform(0.0, math.tau)
        for i in range(count):
            theta = offset + math.tau * (i + rng.uniform(-0.145, 0.145)) / count
            ray = math.cos(theta) * x + math.sin(theta) * z
            start = o + size * (0.093 * ray + (0.027 if i % 2 else -0.032) * axis)
            direction = ray + axis * (rng.uniform(-0.15, 0.12) + 0.175 * (i % 2))
            petals.append(
                blade(
                    start,
                    direction,
                    axis,
                    size * rng.uniform(0.82, 1.04),
                    size * rng.uniform(0.123, 0.177),
                    i % 2,
                    scan,
                    rng,
                )
            )

        # The stems enter the existing pot within the original planting radius.
        foot = (o - np.array([0.05, 0.0, -0.036])) * [0.216, 0.0, 0.216] + [0.05, 0.064, -0.036]
        lateral = unit((o - foot) * [1.0, 0.0, 1.0])
        side = np.cross(UP, lateral)
        tip = o - axis * size * 0.012
        t = np.linspace(0.0, 1.0, 21)
        control = tip - axis * np.linalg.norm(tip - foot) * 0.23
        path = (
            foot
            + (tip - foot) * t[:, None] ** 1.48
            + ((control - tip) * t[:, None] ** 3.6 * (1.0 - t[:, None]) * 4.0)
        )
        stems.append(stem(path, size * 0.032 * (1.1 - 0.31 * t), side, scan))
        for k, index in enumerate([8, 10, 12, 14, 16]):
            direction = 0.42 * lateral + (0.55 if k % 2 else -0.55) * side + rng.uniform(0.12, 0.72) * UP
            length = rng.uniform(0.106, 0.167) * (1.04 - 0.047 * k)
            leaves.append(
                blade(
                    path[index],
                    direction,
                    UP,
                    length,
                    length * rng.uniform(0.119, 0.195),
                    2 + k % 2,
                    scan,
                    rng,
                )
            )
    return [
        group(petals, 0.0, 0.379, 28),
        group(centers, 0.379, 0.49, 12),
        combine([group(leaves, 0.49, 0.844, 20), group(sepals, 0.844, 0.92, 12)]),
        group(stems, 0.92, 1.0, 12),
    ]


def frond_axes(source):
    p, tri, _ = geometry(source)[0]
    # Weld only for finding connected fronds, retaining the original pot separately.
    _, indices = np.unique(p.round(5), axis=0, return_inverse=True)
    indices = indices.ravel()
    groups = np.arange(indices.max() + 1)
    for a, b, c in indices[tri]:
        for other in (b, c):
            if groups[a] != groups[other]:
                groups[groups == groups[other]] = groups[a]
    for group_id in np.unique(groups):
        pts = p[groups[indices] == group_id]
        if len(pts) < 3:
            continue
        radius = np.linalg.norm(pts - [0.0, 0.8, 0.0], axis=1)
        foot = pts[np.argmin(radius)].astype(float)
        foot[1] = 0.794
        tip = pts[np.argsort(radius)[-2:]].mean(0)
        yield foot, tip, float(pts[:, 1].max())


def palm(axes, scan):
    rng = np.random.default_rng(347)
    leaves, branches = [], []
    for foot, tip, top in axes:
        outward = unit((tip - foot) * [1.0, 0.0, 1.0])
        side = np.cross(UP, outward)
        rise = top - max(tip[1], foot[1])
        t = np.linspace(0.0, 1.0, 53)
        # The lower leaves crook over at the edge of the planter.
        path = foot + (tip - foot) * t[:, None] ** 1.45 + (t - t * t)[:, None] * UP * (0.47 + 3.05 * rise)
        branches.append(stem(path, (1.2 - t) * 0.005, side, scan))
        tangent = unit(np.gradient(path, axis=0))
        for k in range(16, 52, 2):
            for sign in (-1, 1):
                j = k + int(sign > 0)
                f = (j - 14) / 38.0
                angle = 1.10 - 0.56 * f + rng.uniform(-0.19, 0.15)
                direction = np.sin(angle) * sign * side + np.cos(angle) * tangent[j]
                normal = unit(np.cross(tangent[j], side))
                size = (0.092 + 0.16 * np.sin(math.pi * f**0.62)) * rng.uniform(0.86, 1.13)
                leaves.append(
                    blade(
                        path[j],
                        direction,
                        normal,
                        size,
                        0.085 * size,
                        2 + int(rng.random() < 0.65),
                        scan,
                        rng,
                        palm=True,
                    )
                )
        leaves.append(blade(tip, tangent[-1], UP, 0.126, 0.014, 3, scan, rng, palm=True))
    return [group(leaves, 0.0, 0.676, 52), group(branches, 0.676, 0.753, len(branches))]


def replace(assets, item, scan, mats, subdivide):
    file = item["file"]
    source = RAW / file
    if item["surfaces"][0] == DAISY:
        parts = bouquet(heads(source), scan)
        materials = [mats[k] for k in ("ray_florets", "disk_florets", "leaf_blades", "petioles")]
    else:
        parts = palm(frond_axes(source), scan)
        # Keep the stone planter in the same glTF and preserve its material.
        p, f, uv = geometry(source)[1]
        n = geometry(source, "NORMAL")[1][2]
        lm = geometry(source, "TEXCOORD_1")[1][2]
        lm = (lm - lm.min(0)) / np.ptp(lm, axis=0) * [0.982, 0.231] + [0.009, 0.76]
        pot = (p, unit(n), uv, f.astype(int), lm)
        for _ in range(2):
            pot = subdivide(*pot)
        parts.append(pot)
        materials = [mats["palm_fronds"], mats["petioles"], item["mesh_renderer"]["draw_materials"][1]]
    write_mesh(assets / file, parts)
    return materials

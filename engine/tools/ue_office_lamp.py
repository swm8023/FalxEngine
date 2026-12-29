"""Rebuild the lamp's leaded shade, in the original lamp's local metres.

The export and its collision-free shade silhouette remain the baked proxy.
In the viewport the rim, metal ribs, enamel wings and cabochons have real
profiles. The replacement is a child so moving the lamp moves the shade.
"""

import itertools
import math
import random
from collections import defaultdict
from functools import cache

import numpy as np
from ue_import_office import uid
from ue_office_detail import variant_source
from ue_office_mesh import glb

# (surface distance, radius, Y), fitted to the two skins of the LOD0 dome.
SHAPE = np.array(
    [
        (0, 0.344, 0.501),
        (0.105, 0.349, 0.55),
        (0.21, 0.346, 0.601),
        (0.32, 0.327, 0.65),
        (0.44, 0.2875, 0.697),
        (0.565, 0.239, 0.737),
        (0.68, 0.189, 0.767),
        (0.81, 0.137, 0.791),
        (0.945, 0.07515, 0.811),
        (1.0, 0.055, 0.816),
    ]
)
TANGENTS = np.gradient(SHAPE[:, 1:], SHAPE[:, 0], axis=0)
# Linear transmission for the different glass melts, including the backlight.
GLASS = {
    "cream": (2.25, 1.53, 0.61),
    "citrine": (1.81, 1.36, 0.35),
    "honey": (1.68, 0.731, 0.143),
    "moss": (0.37, 0.535, 0.075),
    "lime": (1.32, 1.5, 0.19),
    "olive": (0.73, 0.92, 0.115),
    "jade": (0.06, 0.43, 0.23),
    "petrol": (0.04, 0.27, 0.24),
    "copper": (1.29, 0.42, 0.094),
    "amber": (2.7, 1.16, 0.26),
    "ruby": (1.45, 0.03, 0.018),
    "carnelian": (2.5, 0.128, 0.022),
    "straw": (1.19, 0.718, 0.19),
    "smoke": (0.5, 0.345, 0.076),
}
METAL = {"lead": (0.095, 0.058, 0.03), "bronze": (0.42, 0.202, 0.063)}


def without_shade(section):
    """Remove only the shell under the brass crown. Retain all other islands."""
    p, n, uv, f, lm = section
    _, verts = np.unique(p.round(5), axis=0, return_inverse=True)
    verts = verts.ravel()
    triangles = verts[f]
    mask = np.zeros(verts.max() + 1, bool)
    mask[verts[np.hypot(p[:, 0], p[:, 2]) > 0.31]] = True
    for _ in range(len(triangles)):
        count = mask.sum()
        mask[triangles[mask[triangles].any(axis=1)]] = True
        if mask.sum() == count:
            break
    keep = ~mask[triangles].all(axis=1) | (p[f][:, :, 1].min(axis=1) > 0.806)
    if keep.all() or not keep.any():
        raise ValueError("Unexpected geometry for the leaded lamp shade")
    ids, order = np.unique(f[keep], return_inverse=True)
    return p[ids], n[ids], uv[ids], order.reshape(-1, 3), None if lm is None else lm[ids]


def unit(v):
    return v / np.maximum(1e-12, np.linalg.norm(v, axis=-1, keepdims=True))


def profile(v):
    i = np.clip(np.searchsorted(SHAPE[:, 0], v) - 1, 0, len(SHAPE) - 2)
    w = SHAPE[i + 1, 0] - SHAPE[i, 0]
    t = ((v - SHAPE[i, 0]) / w)[..., None]
    a, b = SHAPE[i, 1:], SHAPE[i + 1, 1:]
    c, d = TANGENTS[i] * w[..., None], TANGENTS[i + 1] * w[..., None]
    e = 3 * (b - a) - 2 * c - d
    g = 2 * (a - b) + c + d
    return a + t * (c + t * (e + t * g)), c + t * (2 * e + 3 * t * g)


def project(u, v, h=0.0):
    """Eight repeated sectors. Both the sheet and its setting follow the same profile."""
    u, v = np.broadcast_arrays(u, v)
    phi = u * (math.pi / 4.0)
    ca, sa = np.cos(phi), np.sin(phi)
    pair, slope = profile(v)
    r, y = pair[..., 0], pair[..., 1]
    dr, dy = slope[..., 0], slope[..., 1]
    # The skirt dips below each dragonfly and scallops at the wingtips.
    f = np.pi * u
    edge = 0.008 * np.sin(2 * f) ** 2 - 0.009 * np.cos(f) ** 32 - 0.004 * np.sin(f) ** 32
    y = y + edge * np.maximum(0.0, 1 - v / 0.21) ** 2
    n = unit(np.stack([dy * ca, -dr, dy * sa], axis=-1))
    return np.stack([r * ca, y, r * sa], axis=-1) + n * np.asarray(h)[..., None], n


@cache
def grid(rows, columns):
    ii = np.arange(rows * columns).reshape((rows, columns))
    a, b, c, d = [t.ravel() for t in (ii[:-1, :-1], ii[1:, :-1], ii[:-1, 1:], ii[1:, 1:])]
    return np.stack([a, b, c, b, d, c], axis=1).reshape((-1, 3))


class Shade:
    def __init__(self):
        self.buffers = defaultdict(list)
        self.rng = random.Random(1910)

    def add(self, key, p, n, uv):
        faces = grid(*p.shape[:2])
        p, n, uv = p.reshape(-1, 3), n.reshape(-1, 3), uv.reshape(-1, 2)
        a, b, c = p[faces].transpose(1, 0, 2)
        orientation = (np.cross(b - a, c - a) * n[faces[:, 0]]).sum()
        if orientation < 0:
            faces = faces[:, [0, 2, 1]]
        self.buffers[key].append((p, n, uv, faces))

    def rib(self, u, v, radius=0.0015, h=0.0, key="lead", sides=6):
        """Round solder beads following a curved cut edge."""
        p, normal = project(u, v, h)
        tangent = unit(np.gradient(p, axis=0))
        across = unit(np.cross(tangent, normal))
        outward = np.cross(across, tangent)
        phase = np.linspace(0, math.tau, sides + 1)[None, :, None]
        n = np.cos(phase) * outward[:, None] + np.sin(phase) * across[:, None]
        x, y = np.meshgrid(np.linspace(0, 1, sides + 1), np.linspace(0, 1, len(p)))
        self.add(key, p[:, None] + radius * n, n, np.stack([x, y], axis=-1))

    def pane(self, key, u, v, height=0.0, bulge=0.00045):
        x, y = np.meshgrid(np.linspace(0, 1, u.shape[1]), np.linspace(0, 1, u.shape[0]))
        bump = bulge * np.sin(math.pi * x) * np.sin(math.pi * y)
        p, n = project(u, v, height + bump)
        g = unit(np.cross(*np.gradient(p, axis=(0, 1))))
        n = unit(n + g * np.sign((n * g).sum(axis=-1, keepdims=True)))
        # Cut a different rectangle out of the opal sheet for every piece.
        origin = np.array([self.rng.uniform(0.02, 0.52), self.rng.uniform(0.02, 0.52)])
        uv = origin + np.stack([x * 0.29, y * 0.44], axis=-1)
        self.add(key, p, n, uv)

    def jewel(self, key, u, v, width, height, relief, base=0.0015):
        theta = np.linspace(0, math.tau, 25)[None, :]
        t = np.linspace(0.002, math.pi / 2, 7)[:, None]
        x, y = np.cos(theta) * np.sin(t), np.sin(theta) * np.sin(t)
        a, b = u + width * x, v + height * y
        p, n = project(a, b, base + relief * np.cos(t))
        tangent = unit(np.stack([-p[..., 2], np.zeros_like(a), p[..., 0]], axis=-1))
        z = np.cos(t)[..., None]
        normal = unit(n * z + tangent * x[..., None] + np.cross(tangent, n) * y[..., None])
        self.add(key, p, normal, np.stack([0.5 + 0.21 * x, 0.5 + 0.26 * y], axis=-1))
        self.rib(a[-1], b[-1], 0.00185, base, "bronze", 8)

    def background(self):
        # Flowing, staggered cells. All four boundaries share identical
        # parameters with their neighbours, including the wrap at sector 8.
        rings = [0.0, 0.12, 0.233, 0.404, 0.532, 0.681, 0.798, 0.936]
        colors = [
            ("copper", "smoke", "honey"),
            ("honey", "straw", "citrine"),
            ("moss", "olive", "citrine", "lime", "olive"),
            ("citrine", "lime", "cream", "olive"),
            ("cream", "honey", "citrine", "lime"),
            ("moss", "olive", "lime", "citrine"),
            ("straw", "cream", "honey"),
        ]
        x, y = np.meshgrid(np.linspace(0.0, 1.0, 6), np.linspace(0.0, 1.0, 8))
        for j, (a, b) in enumerate(itertools.pairwise(rings)):
            for i in range(48):
                s = (i + x) / 6.0 - 0.5
                t = a + (b - a) * y
                u = s + 0.041 * np.sin(t * math.pi * 6) * np.sin(s * math.tau)
                v = t + np.sin(t * math.pi / 0.936) * (
                    0.022 * np.cos(6 * math.pi * s) + 0.022 * np.cos(4 * math.pi * s)
                )
                self.pane(self.rng.choice(colors[j]), u, v)
                self.rib(u[:, 0], v[:, 0])
                self.rib(
                    u[0], v[0], 0.0026 if j in (0, 2) else 0.0016, 0.0004, "bronze" if j == 0 else "lead"
                )

    def wing(self, i, side, upper):
        x, y = np.meshgrid(np.linspace(0.0, 1.0, 49), np.linspace(-1.0, 1.0, 7))
        u = i + side * (0.035 + 0.422 * x)
        arc = np.sin(np.pi * x)
        mid = 0.116 + 0.043 * arc + 0.011 * x if upper else 0.073 - 0.022 * arc + 0.022 * x
        v = mid + y * (0.011 + (0.035 if upper else 0.027) * arc**0.58)
        self.pane("straw" if upper else "honey", u, v, 0.0034, 0.001)
        for a, b in [(u[0], v[0]), (u[-1], v[-1]), (u[:, 0], v[:, 0]), (u[:, -1], v[:, -1])]:
            self.rib(a, b, 0.0017, 0.0036)
        for row in (2, 4):
            vein = v[row] + 0.0034 * np.sin(5 * math.pi * x[row] + row)
            self.rib(u[row], vein, 0.00083, 0.00442)
        for col in range(2, 47, 3):
            # Bound curvature near the wingtip. A sharp reversal over a
            # single subdivision turns the inside of the solder bead inside out.
            bend = col + np.sin(np.linspace(-1.2, 3.3, 7)) * self.rng.uniform(0.36, 0.81)
            a, b = [np.array([np.interp(t, np.arange(49), r) for t, r in zip(bend, data)]) for data in (u, v)]
            self.rib(a, b, 0.00067, 0.00442, "bronze")

    def garland(self, i, side):
        # The ruby berries sit at the intersections of copper-foil strips.
        # Each piece follows the dome rather than bridging it with a chord.
        x = np.linspace(0, 1, 16)
        points = (
            [(0.0, 0.465)]
            + [(0.115 + 0.13 * j, 0.368 + 0.05 * math.cos(j * 1.82)) for j in range(3)]
            + [(0.5, 0.294)]
        )
        for k, ((u0, v0), (u1, v1)) in enumerate(itertools.pairwise(points)):
            u = u0 + (u1 - u0) * x
            v = v0 + (v1 - v0) * x + 0.011 * np.sin(math.pi * x)
            self.rib(i + side * u, v, 0.00144, 0.00068)
            j = 1 if k < 2 else -1
            self.rib(
                i + side * (u + 0.01 * np.sin(2 * math.pi * x)),
                v - 0.06 * np.sin(math.pi * x) * j,
                0.00106,
                0.00058,
            )
        for sign in (-1.0, 1.0):
            u = 0.27 + 0.091 * np.cos(np.pi * x)
            v = 0.505 + 0.076 * np.sin(np.pi * x) * sign
            self.rib(i + side * u, v, 0.00137, 0.001)
        self.rib(i + side * (0.27 + 0.04 * np.sin(np.pi * x)), 0.425 + 0.176 * x, 0.00111, 0.0008)

    def assemble(self):
        self.background()
        for i in range(8):
            for side in (-1, 1):
                self.garland(i, side)
                self.wing(i, side, False)
                self.wing(i, side, True)
                for j in range(3):
                    self.jewel(
                        "ruby" if j != 1 else "carnelian",
                        i + side * (0.115 + 0.13 * j),
                        0.368 + 0.05 * math.cos(j * 1.82),
                        0.032,
                        0.021,
                        0.005,
                    )
                self.jewel("petrol", i + side * 0.27, 0.505, 0.05, 0.060, 0.005)
            self.jewel("jade", i + 0.5, 0.294, 0.04, 0.046, 0.006)
            for j in range(9):
                self.jewel(
                    "amber" if j % 3 else "copper", i, 0.155 + j * 0.053, 0.044 - j * 0.0022, 0.0265, 0.004
                )
            self.jewel("amber", i, 0.093, 0.059, 0.047, 0.008, 0.004)
            self.jewel("carnelian", i, 0.037, 0.053, 0.029, 0.007, 0.004)
        for v, width in ((0.004, 0.0038), (0.936, 0.004), (0.95, 0.003)):
            self.rib(np.linspace(0.0, 8.0, 513), np.full(513, v), width, 0.0009, "bronze", 9)
        return self

    def sections(self):
        for key, parts in self.buffers.items():
            points, normals, tex, tris = zip(*parts)
            start = np.cumsum([0] + [len(t) for t in points[:-1]])
            yield (
                key,
                (
                    np.concatenate(points),
                    np.concatenate(normals),
                    np.concatenate(tex),
                    np.concatenate([f + idx for f, idx in zip(tris, start)]),
                    None,
                ),
            )


def add_shade(scene, assets, parent):
    keys, parts = zip(*Shade().assemble().sections())
    mesh = glb(assets, "Dragonfly", *parts[0], extra=parts[1:])
    ids = []
    for key in keys:
        mat = uid("glass/" + key)
        if key in GLASS:
            tint = GLASS[key]
            jewel = key in ("ruby", "jade", "carnelian", "copper", "amber", "petrol")
            gain = 0.128 if jewel else 0.265
            surface = {
                "uid": mat,
                "base_color": [min(0.91, 0.214 * c) for c in tint] + [1.0],
                "metallic": 0.12 if jewel else 0.0,
                "roughness": 0.153 if jewel else 0.259,
                "clearcoat": 0.74,
                "coat_roughness": 0.118 if jewel else 0.155,
                "emissive_factor": [x * gain for x in tint],
                "emissive_texture": uid("detail/opal"),
                "base_color_texture": uid("detail/opal"),
                "double_sided": True,
                "translucency": 0.25 if jewel else 0.36,
            }
            if (assets / "textures/catspaw.png").is_file():
                surface["detail"] = {
                    "texture": uid("detail/catspaw"),
                    "tiling": 1.0,
                    "albedo": 0.19 if jewel else 0.49,
                    "normal": 0.054 if jewel else 0.153,
                    "roughness": -0.072,
                }
        else:
            surface = {
                "uid": mat,
                "base_color": [*METAL[key], 1.0],
                "metallic": 0.91,
                "roughness": 0.33 if key == "lead" else 0.245,
                "clearcoat": 0.13,
            }
        (assets / f"materials/glass_{key}.material.toml").write_text(variant_source(surface), encoding="utf8")
        ids.append(mat)
    scene.add(
        "Dragonfly",
        parent=parent,
        mesh_renderer={"mesh": mesh, "draw_materials": ids, "cast_shadow": True, "receive_shadow": True},
    )

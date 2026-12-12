"""Close-up geometry for the single-volume binding used by the office.

Work in the local space of the exported six-sided book. Reproject both UE
texture coordinates and baked lightmap coordinates onto the added relief.
Instances, their transforms and the two original atlas charts stay editable.
"""

import numpy as np
from ue_import_office import fields, uid
from ue_office_mesh import glb
from ue_office_occlusion import geometry


class Charts:
    def __init__(self, path):
        vertices, _, uv = geometry(path)[0]
        _, _, uv1 = geometry(path, "TEXCOORD_1")[0]
        if len(vertices) != 24 or uv1 is None:
            raise ValueError("Expected the UE single-volume mesh with two UV channels")
        self.lo, self.hi = vertices.min(0), vertices.max(0)
        self.projection = {}
        for idx in range(0, 24, 4):
            block = slice(idx, idx + 4)
            patch = vertices[block]
            axis = int(np.argmin(np.ptp(patch, axis=0)))
            sign = 1 if 2 * patch[:, axis].mean() > self.lo[axis] + self.hi[axis] else -1
            source = self.homogeneous(axis, patch)
            coords = np.column_stack([uv[block], uv1[block]])
            self.projection[axis, sign] = np.linalg.lstsq(source, coords, rcond=None)[0]

    @staticmethod
    def homogeneous(axis, points):
        return np.column_stack([np.delete(points, axis, axis=1), np.ones(len(points))])

    def project(self, axis, sign, points):
        coords = self.homogeneous(axis, points) @ self.projection[axis, sign]
        return coords[:, :2], coords[:, 2:]


class Section:
    def __init__(self, charts):
        self.charts = charts
        self.parts = []
        self.count = 0

    def patch(self, axis, sign, grid, normals, face=None, uv=None):
        height, width, _ = grid.shape
        index = np.arange(height * width).reshape(height, width) + self.count
        a, b, c, d = (p.flatten() for p in (index[:-1, :-1], index[1:, :-1], index[:-1, 1:], index[1:, 1:]))
        triangles = np.stack((a, b, c, c, b, d), axis=1).reshape((-1, 3))
        points, normals = grid.reshape(-1, 3), normals.reshape(-1, 3)
        # Keep winding correct when the local y/z basis is reversed.
        edge = np.cross(points[width] - points[0], points[1] - points[0])
        if edge[axis] * sign < 0:
            triangles = triangles[:, ::-1]
        color, light = self.charts.project(*(face or (axis, sign)), points)
        self.parts.append((points, normals, color if uv is None else uv, triangles, light))
        self.count += len(points)

    def box(self, lo, hi, radius, cover=None):
        # Project the outer edges onto a rounded box. Vertices along a
        # shared edge have identical normals but independent UV seams.
        for axis in range(3):
            a, b = (axis + 1) % 3, (axis + 2) % 3

            def knots(i):
                return [lo[i], lo[i] + radius, hi[i] - radius, hi[i]]

            v, u = np.meshgrid(knots(a), knots(b), indexing="ij")
            for sign in (-1, 1):
                p = np.empty((*u.shape, 3))
                p[..., axis] = hi[axis] if sign == 1 else lo[axis]
                p[..., a], p[..., b] = v, u
                centre = np.clip(p, lo + radius, hi - radius)
                n = p - centre
                n /= np.linalg.norm(n, axis=2, keepdims=True)
                # Wrap the board material over its edges instead of using paper.
                self.patch(axis, sign, centre + radius * n, n, (0, cover) if cover else None)

    def arrays(self):
        return tuple(np.concatenate(columns) for columns in zip(*self.parts))


def bound_book(assets, original, source="bindings"):
    charts = Charts(original)
    lo, hi = charts.lo.astype(float), charts.hi.astype(float)
    body = Section(charts)
    board = 0.00315
    depth = hi[2] - 0.012
    for side in (-1, 1):
        start = lo[0] if side == -1 else hi[0] - board
        body.box(
            np.array([start, lo[1], lo[2]]), np.array([start + board, hi[1], depth + 0.0004]), 0.00105, side
        )
    # Three slightly uneven signatures, recessed behind the boards.
    cuts = np.linspace(lo[0] + board, hi[0] - board, 4)
    for i, inset in enumerate([0.005, 0.0058, 0.0047]):
        body.box(
            np.array([cuts[i], lo[1] + 0.0039, lo[2] + inset]),
            np.array([cuts[i + 1], hi[1] - 0.0039, depth + 0.001]),
            0.00035,
        )

    spine = Section(charts)
    # Follow the gilded bands on the scan. The curved leather turns into
    # the boards, with a narrow rolled edge at both ends of the spine.
    bands = np.array(BANDS[source])
    knots = (bands[:, None] + np.array([-0.018, -0.008, 0, 0.008, 0.018])).ravel()
    rows = np.sort(np.r_[0.0, 0.005, 0.013, knots, 0.995, 1.0])
    v, arc = np.meshgrid(rows, np.linspace(-1.45, 1.45, 13), indexing="ij")
    ridges = 0.00155 * np.exp(-(((v[..., None] - bands) / 0.009) ** 2)).sum(axis=-1)
    edge = np.minimum(1.0, np.minimum(v, 1.0 - v) * 86.0)
    x = (lo[0] + hi[0]) * 0.5 + (hi[0] - lo[0]) * 0.5 * np.sin(arc) / np.sin(1.45)
    y = hi[1] - v * (hi[1] - lo[1])
    z = depth + ((0.012 + ridges) * np.cos(arc) - 0.0014) * edge
    surface = np.stack([x, y, z], axis=2)
    dv, du = np.gradient(surface, rows, arc[0], axis=(0, 1))
    normal = np.cross(dv, du)
    normal /= np.linalg.norm(normal, axis=2, keepdims=True)
    uv = np.stack([0.5 + arc / 2.9, v], axis=2).reshape(-1, 2)
    spine.patch(2, 1, surface, normal, uv=uv)
    return glb(assets, book_name(source), *body.arrays(), extra=[spine.arrays()])


# Each title has a distinct matching cover on the original UE atlas.
EDITIONS = {
    "bindings": (
        ("Astronomy", 19),
        ("Botany", 4),
        ("Antiquity", 3),
        ("Optics", 21),
        ("Poetry", 15),
        ("Atlas", 5),
    ),
    "sciences": (
        ("Geology", 7),
        ("Mechanics", 13),
        ("Herbals", 9),
        ("Euclid", 1),
        ("Marine", 12),
        ("Physics", 17),
    ),
    "humanities": (
        ("Essays", 10),
        ("Voyages", 0),
        ("FieldGuide", 18),
        ("Flight", 11),
        ("Rome", 20),
        ("Letters", 16),
    ),
}
COVERS = {title: cell for editions in EDITIONS.values() for title, cell in editions}
SOURCES = {title: atlas for atlas, editions in EDITIONS.items() for title, _ in editions}
BANDS = {
    "bindings": (0.129, 0.387, 0.539, 0.676, 0.81, 0.975),
    "sciences": (0.131, 0.467, 0.592, 0.732, 0.829),
    "humanities": (0.191, 0.503, 0.653, 0.795),
}
# Keep the reading order stable, without adjacent copies of the same book
# on the three foreground stacks. Entity IDs follow the source scene.
DESK = {
    642: "Astronomy",
    643: "Botany",
    644: "Antiquity",
    649: "Flight",
    650: "FieldGuide",
    651: "Essays",
    652: "Geology",
    665: "Mechanics",
    666: "Voyages",
    667: "Poetry",
    668: "Atlas",
    639: "Herbals",
    640: "Physics",
    641: "Rome",
    681: "Marine",
    682: "Euclid",
    683: "Letters",
    684: "Optics",
}


def book_name(source):
    return "HalfBound" if source == "bindings" else "HalfBound_" + source


def spines(assets, scans):
    result = {}
    for title, atlas in SOURCES.items():
        if not (scans / (atlas + ".png")).is_file():
            continue
        index = [name for name, _ in EDITIONS[atlas]].index(title)
        cloth = title in ("Voyages", "Letters") and (scans / "wool.png").is_file()
        mat = uid("spine/" + title)
        surface = {
            "uid": mat,
            "base_color": [0.68, 0.66, 0.62, 1.0],
            "metallic": 0.028 if cloth else 0.135,
            "roughness": 0.79 if cloth else 0.435,
            "clearcoat": 0.0 if cloth else 0.25,
            "coat_roughness": 0.292,
            "sheen": 0.24 if cloth else 0.0,
            "base_color_texture": uid("detail/" + atlas),
            "uv_transform": [0.949 / 6, 0.991, (index + 0.0255) / 6, 0.0045],
        }
        fine = {
            "texture": uid("detail/wool" if cloth else "detail/calf"),
            "tiling": 2.0,
            "albedo": 0.3,
            "normal": 0.125,
            "roughness": -0.112,
        }
        text = fields(surface) + "\n[detail]\n" + fields(fine)
        (assets / f"materials/spine_{title}.material.toml").write_text(text, encoding="utf8")
        result[title] = mat
    return result


def edition(item, library):
    title = DESK.get(item["id"])
    if title not in library:
        title = tuple(library)[item["id"] * 5 % len(library)]
    return title, COVERS[title]

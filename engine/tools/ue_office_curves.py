"""Model refinements for close shots in College Office.

Subdivide only the preview copies of selected props. UV seams and all
authored lightmap charts remain separate, even along a shared silhouette.
"""

import numpy as np
import ue_import_office as office
import ue_office_lamp as lamp
import ue_office_pantry as pantry
import ue_office_porcelain as porcelain
from ue_office_mesh import write_mesh
from ue_office_occlusion import geometry

# Refinement level for the first material slot, additional slots as needed.
# Never subdivide the cutout fur cards on the toy or the leaves of a plant.
LEVELS = {
    "MI_Tiengen_Plate01a": (3,),
    "MI_BecklandTheatre_Table001": (3,),
    "MI_Coffeeshop_Showbox001": (3,),
    "MI_Coffeeshop_ShowboxHZ001": (2,),
    "MI_Toy001": (2, 0),
    "MI_Tiengen_Candle01a": (2,),
    "MI_Telescope_01": (1,),
    "MI_Magnifier01": (2,),
    "MI_Flowerpot": (2, 0),
    "MI_Pirate_School_PotionRoom_Bottleholder": (2, 3),
    "MI_OrderClockAnnex_BW_Plate001": (2,),
    "MI_Coffeeshop_Table": (2,),
    "MI_Lamp_018_A": (2,),
    "MI_Divination_GlassHZ01A": (2,),
}


def normalized(v):
    return v / np.maximum(np.linalg.norm(v, axis=1, keepdims=True), 1e-12)


def dot(u, v):
    return (u * v).sum(axis=1, keepdims=True)


def subdivide(pos, normal, uv, faces, lightmap):
    """Bisect shared edges on the circular arc inferred from their normals.

    For an arc with half-angle a and chord d, its midpoint rises by
    dot(d,n1-n0) / (4*(1+cos(a))). Fade that correction on hard folds,
    long nearly vertical edges of flat parts and non-manifold corners.
    """
    pairs = faces[:, [[0, 1], [1, 2], [2, 0]]].reshape(-1, 2)
    edges, orders = np.unique(np.sort(pairs, axis=1), axis=0, return_inverse=True)
    i, j = edges.T
    a, b, c = faces.T
    ab, bc, ca = orders.reshape(-1, 3).T + len(pos)
    triangles = np.column_stack([a, ab, ca, ab, b, bc, ca, bc, c, ab, bc, ca]).reshape(-1, 3)
    chord = pos[j] - pos[i]
    n0, n1 = normal[i], normal[j]
    half = n0 + n1
    cosine = np.linalg.norm(half, axis=1, keepdims=True) * 0.5
    mid = normalized(half)
    mid = np.where(cosine < 1e-5, n0, mid)
    amount = dot(chord, n1 - n0) / (4 * (1 + cosine))
    weight = np.clip((cosine - 0.69) / 0.16, 0, 1)
    weight *= np.clip(1.1 - 2.2 * abs(dot(normalized(chord), mid)), 0, 1)
    delta = mid * (amount * weight)
    # Match offsets on both sides of a split UV / hard edge. Prefer the
    # curved side of a bevel over the flat cap. Keep separate normals.
    _, corner = np.unique(np.round(pos, 6), axis=0, return_inverse=True)
    geom_edge = np.sort(corner.ravel()[edges], axis=1)
    _, group = np.unique(geom_edge, axis=0, return_inverse=True)
    group = group.ravel()
    order = np.lexsort((-np.linalg.norm(delta, axis=1), group))
    first = order[np.r_[True, np.diff(group[order]) != 0]]
    delta = delta[first[group]]

    def split(values, new=None):
        if values is None:
            return None
        if new is None:
            new = (values[i] + values[j]) * 0.5
        return np.concatenate((values, new))

    p = split(pos, (pos[i] + pos[j]) * 0.5 + delta)
    return p, split(normal, mid), split(uv), triangles, split(lightmap)


# The sliding stand's brass ferrule sits perpendicular to local Z. Its
# aperture is 71.25 mm from the optical axis; seat the rim inside the metal.
LENS_CENTER = np.array([-0.21235204, 0.42231789, 0.11824714])
LENS_RADIUS = 0.648
LENS_DEPTH = 0.016
LENS_APERTURE = 0.07185


def crown_glass():
    """A closed pair of spherical caps, without duplicate polar vertices."""
    rings, sides = 28, 128
    theta = np.arange(sides) * (2.0 * np.pi / sides)
    distance = np.linspace(0.0, LENS_APERTURE, rings + 1)[1:, None]
    x = np.r_[0.0, (distance * np.cos(theta)).ravel()]
    y = np.r_[0.0, (distance * np.sin(theta)).ravel()]
    z = np.sqrt(LENS_RADIUS**2 - x * x - y * y)
    h = z + (LENS_DEPTH / 2 - LENS_RADIUS)
    if h.min() <= 0:
        raise ValueError("Front and back of the lens intersect inside the aperture")
    front = np.column_stack((x, y, h))
    normal = np.column_stack((x, y, z)) / LENS_RADIUS
    back = np.array([1, 1, -1])
    positions = LENS_CENTER + np.vstack((front, front * back))
    normals = np.vstack((normal, normal * back))
    texcoord = (positions[:, :2] - LENS_CENTER[:2]) / (2 * LENS_APERTURE) + 0.5

    slots = np.arange(1, len(front)).reshape(rings, sides)
    next_slot = np.roll(slots, -1, axis=1)
    cap = np.column_stack((np.zeros(sides, dtype=int), slots[0], next_slot[0]))

    def bridge(a, b, c, d):
        return np.stack((a, b, d, a, d, c), axis=-1).reshape(-1, 3)

    faces = np.vstack((cap, bridge(slots[:-1], slots[1:], next_slot[:-1], next_slot[1:])))
    rim = bridge(slots[-1], slots[-1] + len(front), next_slot[-1], next_slot[-1] + len(front))
    triangles = np.vstack((faces, faces[:, ::-1] + len(front), rim))
    # Transparent optics are excluded from the stand's diffuse lightmap.
    return positions, normals, texcoord, triangles, None


def lens_material(assets):
    from ue_office_detail import variant_source

    uid = office.uid("material/crown_glass")
    surface = {
        "uid": uid,
        "alpha_mode": "blend",
        "metallic": 0.0,
        "roughness": 0.047,
        "base_color": [0.945, 0.99, 0.969, 1.0],
        "transmission": {
            "amount": 1.0,
            "ior": 1.517,
            "thickness": LENS_DEPTH,
            "attenuation_distance": 0.033,
            "lens_radius": LENS_RADIUS,
            "dispersion": 0.0081,
        },
    }
    (assets / "materials/crown_glass.material.toml").write_text(variant_source(surface), encoding="utf8")
    return uid


def refine(assets, item, packets, *, stock=False, replace_shade=False):
    """Read UE LOD0, always rebuild from that original, retain the asset UID."""
    surfaces = item.get("surfaces")
    if not surfaces or surfaces[0] not in LEVELS:
        return False
    source = office.RAW / item["file"]
    target = assets / item["file"]
    if packets and surfaces == ["MI_Coffeeshop_ShowboxHZ001"]:
        write_mesh(target, pantry.packet(stock))
        return True
    levels = LEVELS[surfaces[0]]
    sections = []
    for i, ((p, f, uv), (_, _, n), (_, _, lm)) in enumerate(
        zip(geometry(source), geometry(source, "NORMAL"), geometry(source, "TEXCOORD_1"))
    ):
        if n is None or uv is None:
            return False
        section = p.astype(float), normalized(n.astype(float)), uv, f.astype(np.int64), lm
        if replace_shade and surfaces[i] == "MI_BecklandTheatre_Table001":
            section = lamp.without_shade(section)
        if surfaces[i] == "MI_Tiengen_Plate01a" and source.stem.endswith("_SM_Coffeeshop_Plant005"):
            section = porcelain.service(section, subdivide)
        else:
            for _ in range(levels[i] if i < len(levels) else 0):
                section = subdivide(*section)
        sections.append(section)
    if surfaces == ["MI_Magnifier01"]:
        sections.append(crown_glass())
    write_mesh(target, sections)
    return True

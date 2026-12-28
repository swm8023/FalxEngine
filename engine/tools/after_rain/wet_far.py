"""Small SSR receivers along the courtyard approach, in Blender metres.

The three batches share the near puddle's material. No reflected view is
requested here. Only a few millimetres of rain remain on the flat apron.
"""
import numpy as np


# Each row describes a connected patch of damp pavement by its centre,
# two half-widths and heading in radians. Overlapping patches blend into
# one shoreline. X and Y here become X and -Z on the Falx road.
_POOLS = (
    # The channel past the near pool turns towards the right-hand drain.
    (-.111, (
        (.05, 4.49, .54, .24, .47),
        (.23, 4.56, .41, .23, .63),
        (.70, 4.92, .28, .19, .43),
        (.76, 4.96, .57, .23, .60),
        (1.34, 5.32, .35, .20, .25),
    )),
    # Broken runnels where the sloping verge meets the level courtyard.
    (-.049, (
        (-.08, 5.93, .54, .25, .02),
        (-.32, 6.01, .32, .16, -.54),
        (.60, 6.83, .43, .18, .76),
        (.94, 7.93, .57, .23, 1.35),
        (1.07, 8.53, .26, .14, .93),
        (.99, 9.46, .33, .25, .09),
        (.95, 10.14, .41, .24, 1.81),
    )),
    # The almost level apron at -40 mm retains about 8 mm of rain between
    # worn patches of aggregate. Leave exposed ridges between the pools.
    (-.03175, (
        (-.40, 6.99, .51, .20, .44),
        (-.06, 7.36, .52, .27, -.18),
        (-.85, 7.75, .29, .22, -.76),
        (-.15, 8.16, .74, .28, .43),
        (-.64, 8.46, .27, .12, .32),
        (.06, 8.47, .35, .13, 1.31),
        (-.16, 8.90, .44, .29, -.69),
        (-.33, 9.54, .57, .24, -.43),
        (.10, 9.41, .24, .15, .84),
        (-.79, 9.90, .47, .21, .34),
        (.09, 9.94, .50, .32, -.17),
        (.15, 10.06, .29, .14, 1.77),
        (-1.03, 10.43, .34, .18, .45),
        (-.38, 10.71, .64, .24, -.21),
        (.17, 10.72, .28, .22, -.17),
        (-.46, 11.63, .38, .18, -.42),
        (.17, 11.43, .42, .25, .28),
        (.25, 11.46, .33, .52, .68),
        (.36, 11.84, .45, .23, 1.31),
        (.42, 12.20, .32, .17, .12),
        (-.47, 12.56, .33, .21, .01),
        (.29, 12.57, .38, .21, -.18),
        (.67, 12.66, .18, .11, .71),
    )),
)


def _mesh(position, index, level, depth):
    """Clip triangles to positive water depth, sharing all cut edges."""
    inside = depth > 0.
    vertices, faces, lookup = [], [], {}

    def vertex(a, b):
        key = (min(a, b), max(a, b))
        if key not in lookup:
            if a == b:
                x, y, bed = position[a]
                d = depth[a]
            else:
                t = depth[a] / (depth[a] - depth[b])
                x, y, bed = position[a] + (position[b] - position[a]) * t
                d = 0.
            # Let the thin film meet the actual road at every cut, even on
            # a flat triangle. The interior of the pool stays at its level.
            lookup[key] = len(vertices)
            vertices.append((x, bed + d - level, -y, d))
        return lookup[key]

    for triangle in index[inside[index].any(axis=1)].tolist():
        polygon = []
        for a, b in zip(triangle, triangle[1:] + triangle[:1]):
            # A road vertex exactly on the waterline is already a cut point.
            if depth[a] >= 0.:
                polygon.append(vertex(a, a))
            if depth[a] * depth[b] < 0.:
                polygon.append(vertex(a, b))
        for i in range(2, len(polygon)):
            faces.append((polygon[0], polygon[i - 1], polygon[i]))
    if not faces:
        return None
    data = np.asarray(vertices, dtype=np.float32)
    points = data[:, :3].copy()
    normal = np.zeros_like(points)
    normal[:, 1] = 1.
    packed = np.minimum(data[:, 3:] / np.array([.015, .04], dtype=np.float32), 1.)
    return points, normal, points[:, [0, 2]], np.asarray(faces, dtype=np.int32), packed


def far_puddles(position, index):
    """Return (world water level, Falx geometry) for each occupied level."""
    x, y, bed = position.T
    # Bank irregularity at roughly the size of the source road triangles.
    margin = (.034 * np.sin(9.7 * x + 5.3 * y) * np.cos(10.9 * y - 3.8 * x)
              + .027 * np.cos(21.3 * x - 17.5 * y + np.sin(8.1 * y))
              + .019 * np.sin(37.9 * x + 29.3 * y))
    pools = []
    for level, patches in _POOLS:
        bank = np.full_like(x, -np.inf)
        for cx, cy, rx, ry, angle in patches:
            c, s = np.cos(angle), np.sin(angle)
            u, v = x - cx, y - cy
            r = np.hypot((c * u + s * v) / rx, (c * v - s * u) / ry)
            bank = np.maximum(bank, (1. - r) * min(rx, ry))
        # Keep the near receiver independent and taper to zero over a few cm.
        depth = np.minimum(level - bed, .075 * np.minimum(bank + margin, y - 4.16))
        mesh = _mesh(position, index, level, depth)
        if mesh is not None:
            pools.append((level, mesh))
    return pools

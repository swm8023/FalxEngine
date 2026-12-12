"""Turned china for the two university tea sets.

The set still uses its original painted porcelain, normal, gilding and
roughness atlas. Keep the sculpted spout, finial and lobed lid of the
teapot. Replace the faceted cups and saucers with turned profiles. Profile
coordinates are in millimetres. The third column follows the source V.
"""

import math

import numpy as np
from ue_office_mesh import combine, sheet

# The ground foot, convex belly, lip and interior form a continuous profile.
CUP = [
    (0.025, 1.2, 0.109),
    (13.0, 1.2, 0.121),
    (18.8, 0.84, 0.137),
    (20.0, 0.13, 0.141),
    (21.0, 0.03, 0.145),
    (24.1, 0.03, 0.153),
    (24.55, 0.43, 0.156),
    (24.46, 1.22, 0.153),
    (23.5, 2.65, 0.143),
    (21.8, 5.45, 0.134),
    (21.68, 6.65, 0.132),
    (23.4, 8.1, 0.128),
    (33.2, 14.6, 0.105),
    (39.5, 19.65, 0.092),
    (44.5, 26.65, 0.076),
    (47.37, 34.2, 0.061),
    (48.76, 43.2, 0.044),
    (49.36, 53.0, 0.024),
    (49.87, 61.0, 0.009),
    (50.16, 64.6, 0.006),
    (50.1, 65.43, 0.005),
    (49.8, 65.89, 0.004),
    (49.13, 66.1, 0.003),
    (48.46, 65.91, 0.446),
    (48.08, 65.45, 0.448),
    (47.97, 64.75, 0.450),
    (47.7, 61.0, 0.455),
    (46.47, 50.0, 0.471),
    (45.86, 43.2, 0.48),
    (43.37, 32.5, 0.493),
    (37.7, 23.6, 0.497),
    (32.5, 19.5, 0.174),
    (24.0, 16.25, 0.192),
    (14.0, 14.5, 0.211),
    (0.025, 14.2, 0.227),
]
PLATE = [
    (0.04, -2.5, 0.195),
    (62.0, -2.5, 0.201),
    (114.0, -2.9, 0.209),
    (124.0, -4.6, 0.214),
    (126.0, -6.45, 0.215),
    (130.0, -6.45, 0.217),
    (132.0, -5.0, 0.218),
    (135.0, 1.8, 0.221),
    (140.0, 5.5, 0.224),
    (171.0, 12.0, 0.232),
    (193.0, 19.6, 0.236),
    (210.0, 26.1, 0.24),
    (216.5, 30.4, 0.159),
    (217.0, 32.4, 0.155),
    (215.6, 34.7, 0.152),
    (213.5, 36.22, 0.149),
    (210.5, 36.8, 0.146),
    (207.6, 36.36, 0.005),
    (203.0, 34.38, 0.008),
    (188.0, 25.2, 0.023),
    (174.0, 18.36, 0.036),
    (162.0, 14.77, 0.044),
    (150.0, 13.24, 0.049),
    (120.0, 13.24, 0.052),
    (74.0, 13.24, 0.056),
    (30.0, 13.24, 0.062),
    (0.04, 13.24, 0.064),
]
HANDLE = [
    (48.04, 49.5, 0.41),
    (49.9, 50.05, 3.05),
    (51.94, 53.67, 4.36),
    (55.96, 58.1, 4.23),
    (61.6, 60.21, 3.78),
    (69.0, 59.44, 3.61),
    (75.0, 54.9, 3.62),
    (77.36, 48.2, 3.85),
    (76.3, 42.1, 3.8),
    (71.9, 36.7, 3.6),
    (57.0, 29.59, 3.1),
    (50.9, 26.73, 3.39),
    (45.9, 23.7, 4.62),
    (42.1, 22.4, 4.36),
    (40.9, 22.8, 0.96),
]


def curve(control, n):
    """Hermite spans with arc-length tangents, preserving the drawn silhouette."""
    p = np.asarray(control, dtype=float)
    d = np.linalg.norm(np.diff(p[:, :2], axis=0), axis=1)[:, None]
    chords = np.diff(p, axis=0) / d
    tangents = np.vstack((chords[0], (chords[1:] + chords[:-1]) * 0.5, chords[-1]))
    a, b = p[:-1, None, :], p[1:, None, :]
    c, e = tangents[:-1, None, :] * d[:, None], tangents[1:, None, :] * d[:, None]
    t = np.linspace(0, 1, n, endpoint=False)[None, :, None]
    values = a + t * (c + t * (3 * (b - a) - 2 * c - e + t * (2 * (a - b) + c + e)))
    # The source atlas has disjoint regions. Don't spline texture
    # coordinates through the unrelated tiles between them.
    return np.vstack([values.reshape(-1, p.shape[1]), p[-1]])


def turned(center, control, bands, chart, sides, twist=0.0, n=4):
    # Build one smooth surface. Only split texture coordinates at the atlas boundaries.
    profile = curve(control, n)
    radius, height = profile[:, 0, None], profile[:, 1, None]
    u = np.linspace(0, 1, sides + 1)[None, :]
    x, z = radius * np.cos(math.tau * u + twist), radius * np.sin(math.tau * u + twist)
    p = np.stack([x + center[0], height + 0 * x, z + center[2]], axis=-1)
    p[:, :, 1] += center[1]
    v = np.r_[0.0, np.cumsum(np.linalg.norm(np.diff(profile[:, :2], axis=0), axis=1))]
    s, t = np.broadcast_arrays(u, (v / v[-1])[:, None])
    # The normal field crosses the splits at the gold bands.
    _, normals, _, _, lm = sheet(p * 0.001, (s, t), (s, t), chart, wrap=True)
    normals = normals.reshape(p.shape)
    lm = lm.reshape(s.shape + (2,))
    chunks = []
    first = 0
    for last, lo, hi in bands:
        rows = slice(first * n, last * n + 1)
        yp = np.linspace(0.0, last - first, (last - first) * n + 1)
        v_source = np.asarray([c[2] for c in control[first : last + 1]])
        if first:
            # The preceding point is shared geometrically but belongs to another UV island.
            v_source[0] = v_source[1] - 0.001
        blend = np.interp(yp, np.arange(last - first + 1), v_source)
        uv = (lo + (hi - lo) * s[rows], np.broadcast_to(blend[:, None], s[rows].shape))
        xyz, _, tex, tris, _ = sheet(p[rows] * 0.001, uv, (s[rows], t[rows]), chart, wrap=True)
        chunks.append((xyz, normals[rows].reshape(-1, 3), tex, tris, lm[rows].reshape(-1, 2)))
        first = last
    if first != len(control) - 1:
        raise ValueError("Incomplete porcelain atlas")
    return combine(chunks)


def handle(center, angle, chart):
    profile = curve(HANDLE, 6)
    r, y, radius = profile.T
    dr, dy = np.gradient(r), np.gradient(y)
    scale = np.hypot(dr, dy)
    dr, dy = dr / scale, dy / scale
    t, w = np.meshgrid(np.linspace(0, 1, 25), np.linspace(0, 1, len(profile)))
    flat = 0.83 + 0.12 * np.sin(w * math.pi)
    off = radius[:, None] * np.cos(t * math.tau) * flat
    across = radius[:, None] * np.sin(t * math.tau) * 1.25
    rad = r[:, None] - dy[:, None] * off
    up = y[:, None] + dr[:, None] * off
    cos, sin = math.cos(angle), math.sin(angle)
    p = (np.stack([rad * cos - across * sin, up, rad * sin + across * cos], axis=-1) + center) * 0.001
    # Curve tangent, radial offset and across form a right-handed basis.
    # Reverse the ring order so the front faces point out of the tube.
    return sheet(p[:, ::-1], (0.755 + 0.087 * w, 0.295 + 0.032 * t), (w, t), chart, wrap=True)


def cup(center, angle, chart):
    x, y, w, h = chart
    body = turned(
        center,
        CUP,
        [(22, 0.745, 0.992), (30, 0.505, 0.74), (34, 0.803, 0.854)],
        (x, y, w, 0.798 * h),
        80,
        angle,
    )
    ear = handle(center, angle, (x, y + 0.825 * h, 0.55 * w, 0.175 * h))
    return combine((body, ear))


def saucer(chart):
    return turned(
        (-3.25, 0.0, 9.54), PLATE, [(11, 0.804, 0.844), (16, 0.747, 0.992), (26, 0.506, 0.74)], chart, 160
    )


def original_pot(section):
    # The tea tray is also exported as an apparently unrelated plant prop.
    # Select the pot and the lid by connectivity to the high vertices.
    p, n, uv, faces, lm = section
    _, index = np.unique(np.round(p, 5), axis=0, return_inverse=True)
    index = index.ravel()
    keep = np.zeros(index.max() + 1, bool)
    keep[index[p[:, 1] > 0.20]] = True
    topology = index[faces]
    while True:
        count = keep.sum()
        keep[topology[keep[topology].any(axis=1)]] = True
        if keep.sum() == count:
            break
    selected = faces[keep[topology].all(axis=1)]
    ids, remapped = np.unique(selected, return_inverse=True)
    if not 0 < len(ids) < len(p):
        raise ValueError("Unexpected islands on the tea service")
    return p[ids], n[ids], uv[ids], remapped.reshape(-1, 3), lm[ids] * [0.577, 0.61] + [0.007, 0.007]


def polish(section):
    """Fair the long turns of the spout and handle, keeping split UVs locked together."""
    p, n, uv, f, lm = section
    points, ids, order = np.unique(p.round(6), axis=0, return_index=True, return_inverse=True)
    order = order.ravel()
    points = p[ids]
    z = points[:, 2]
    handle = np.clip((z + 0.018) / 0.022, 0, 1) * np.clip((points[:, 1] - 0.10) / 0.045, 0, 1)
    spout = np.clip((-0.121 - z) / 0.04, 0, 1) * np.clip((0.225 - points[:, 1]) / 0.024, 0, 1)
    amount = np.maximum(handle, spout * 0.75)[:, None]

    def relax(x, tris, weight, steps):
        a = tris.ravel()
        b = tris[:, [1, 2, 0]].ravel()
        degree = np.maximum(1, np.bincount(a, minlength=len(x)))[:, None]
        for strength in steps:
            average = np.stack([np.bincount(a, weights=x[b, i], minlength=len(x)) for i in range(3)], axis=1)
            x = x + weight * strength * (average / degree - x)
        return x

    # A positive and a negative step remove kinks without shrinking
    # the loops like repeated unweighted subdivision would do.
    points = relax(points, order[f], amount, [0.61, -0.48] * 3)
    n = relax(n, f, amount[order], [0.54, 0.39])
    n /= np.maximum(np.linalg.norm(n, axis=1, keepdims=True), 1e-10)
    return points[order], n, uv, f, lm


def service(section, split):
    pot = original_pot(section)
    for i in range(3):
        pot = split(*pot)
        if i < 2:
            pot = polish(pot)
    parts = [pot, saucer((0.009, 0.631, 0.982, 0.36))]
    placements = [(15.58, 112.67, 90.2), (-96.05, 40.7, 115.6), (86.78, 26.54, 55.2)]
    for i, (x, z, angle) in enumerate(placements):
        parts.append(cup((x, 13.22, z), math.radians(angle), (0.596, 0.008 + 0.206 * i, 0.395, 0.196)))
    return combine(parts)

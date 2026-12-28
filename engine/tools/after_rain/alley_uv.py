"""CPU-only conversion helpers for the static meshes in Hidden Alley.

Build charts in metres. In particular the original repeating, overlapping or
mirrored material UVs must never be reused as lightmap coordinates.
"""
import numpy as np


def components(tris, vertex_count):
    """Connected components without allocating a Python object per vertex."""
    parent = np.arange(vertex_count, dtype=np.int32)
    while True:
        rooted = parent[tris]
        small = rooted.min(axis=1)
        large = rooted.max(axis=1)
        if np.array_equal(small, large):
            return parent
        # Hook larger roots to smaller roots. Flatten every chain before
        # advancing, even when a long cable spans thousands of edges.
        np.minimum.at(parent, large, small)
        while True:
            shortened = parent[parent]
            if np.array_equal(shortened, parent):
                break
            parent = shortened


def sparse_clusters(tris, positions, ratio):
    """Thin dense scattered props by island. Never remove individual triangles."""
    roots = components(tris, len(positions))[tris[:, 0]]
    # Repeatable per-island selection, independent of Blender's random seed.
    hashed = roots.astype(np.uint32) * np.uint32(0x9e3779b9)
    return hashed < int(ratio * (1 << 32))


def project(points, axis):
    # A vertical wall faces the street. Keep Y or X as its horizontal
    # coordinate, with Z always up. The road uses XY.
    return np.column_stack((
        np.where(axis == 0, points[:, 1], points[:, 0]),
        np.where(axis == 2, points[:, 1], points[:, 2]),
    ))


def lightmap(points, faces):
    """Split on changes of dominant face normal and pack padded chart rectangles."""
    tri = points[faces]
    cross = np.cross(tri[:, 1] - tri[:, 0], tri[:, 2] - tri[:, 0])
    axis = np.argmax(abs(cross), axis=1).astype(np.int32)
    side = axis * 2 + (cross[np.arange(len(axis)), axis] < 0)
    projected = project(tri.reshape(-1, 3), np.repeat(axis, 3))
    # Connectivity is defined within each of the six orthogonal projections.
    # The input is indexed on the original mesh, before splitting UV seams.
    split = faces + side[:, None] * len(points)
    groups = components(split, 6 * len(points))[split[:, 0]]
    count, chart = np.unique(groups, return_inverse=True)
    chart = np.repeat(chart, 3)
    lo = np.full((len(count), 2), np.inf)
    hi = -lo
    np.minimum.at(lo, chart, projected)
    np.maximum.at(hi, chart, projected)
    size = hi - lo
    pad = max(1e-6, 0.0035 * np.sqrt(np.prod(size, axis=1).sum()))
    rect = size + 2 * pad
    width = max(rect[:, 0].max(), np.sqrt(np.prod(rect, axis=1).sum()))
    offsets = np.empty_like(rect)
    x = y = h = 0.0
    for i in np.argsort(-rect[:, 1], kind="stable"):
        w_i, h_i = rect[i]
        if x + w_i > width:
            x, y, h = 0.0, y + h, 0.0
        offsets[i] = (x, y)
        x += w_i
        h = max(h, h_i)
    uv = (projected - lo[chart] + offsets[chart] + pad) / max(width, y + h)
    return uv.astype(np.float32)

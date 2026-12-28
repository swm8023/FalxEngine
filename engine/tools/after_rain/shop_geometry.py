"""Small mesh builders used by the workshop. Dimensions and UV density are in metres."""

from itertools import product
from math import cos, pi, sin, tau

import bpy
from mathutils import Euler, Matrix, Vector

X, Y, Z = Vector((1, 0, 0)), Vector((0, 1, 0)), Vector((0, 0, 1))
O = Vector((0, 0, 0))


def frame(axis):
    w = Vector(axis).normalized()
    u = X if abs(w.x) < .95 else Y
    u = (u - w * w.dot(u)).normalized()
    return u, w.cross(u), w


def rounded_path(points, radius, steps=4):
    """Fillet straight segments using trimmed quadratic curves."""
    points = [Vector(p) for p in points]
    path = [points[0]]
    for a, b, c in zip(points, points[1:], points[2:]):
        d = min(radius, .49 * (a - b).length, .49 * (c - b).length)
        p, q = b + (a - b).normalized() * d, b + (c - b).normalized() * d
        for j in range(steps + 1):
            t = j / steps
            path.append((1 - t)**2 * p + 2 * t * (1 - t) * b + t * t * q)
    return [*path, points[-1]]


class Parts:
    """Batch repeated components into one mesh per logical part with material slots."""

    def __init__(self, name, palette):
        self.name, self.palette = name, palette
        self.vertices, self.faces, self.uvs = [], [], []
        self.slots, self.materials, self.smooth = {}, [], []

    def add(self, coordinates):
        start = len(self.vertices)
        self.vertices.extend(Vector(v) for v in coordinates)
        return list(range(start, len(self.vertices)))

    def face(self, indices, mat, uv=None, smooth=False):
        self.faces.append(indices)
        self.materials.append(self.slots.setdefault(mat, len(self.slots)))
        self.smooth.append(smooth)
        if uv is None:
            # Stable box projection, including across neighbouring wall pieces.
            a, b, c = (self.vertices[i] for i in indices[:3])
            n = (b - a).cross(c - a)
            axis = max(range(3), key=lambda i: abs(n[i]))
            u, v = [(Y, Z), (X, Z), (X, Y)][axis]
            uv = ((self.vertices[i].dot(u), self.vertices[i].dot(v)) for i in indices)
        scale = self.palette[mat].get("shop_tile_m", 1.)
        self.uvs.extend(value / scale for pair in uv for value in pair)

    def box(self, center, size, mat, bevel=0, rot=None):
        """Chamfer the twelve edges without modifiers or duplicated face vertices."""
        c = Vector(center)
        r = Vector(size) * .5
        b = min(bevel, .9 * min(r))
        matrix = rot if isinstance(rot, Matrix) else Euler(rot or (0, 0, 0)).to_matrix()
        indices = {}
        basis = (X, Y, Z)
        for sign in product((-1, 1), repeat=3):
            for axis in range(3 if b else 1):
                q = Vector([sign[i] * (r[i] - (b if i != axis else 0)) for i in range(3)])
                indices[sign, axis] = self.add([c + matrix @ q])[0]
        for i in range(3):
            j, k = (i + 1) % 3, (i + 2) % 3
            for s in (-1, 1):
                order = [(-1, -s), (1, -s), (1, s), (-1, s)]
                ring = [tuple(s * basis[i] + a * basis[j] + d * basis[k]) for a, d in order]
                self.face([indices[q, i if b else 0] for q in ring], mat)
                if b:
                    for t in (-1, 1):
                        # Join +i/-i to +j/-j, once per pair of axes.
                        ends = [tuple(s * basis[i] + t * basis[j] + h * basis[k])
                                for h in (-s * t, s * t)]
                        a, d = ends
                        self.face([indices[a, i], indices[a, j], indices[d, j], indices[d, i]], mat)
        if b:
            for s in product((-1, 1), repeat=3):
                order = (0, 1, 2) if s[0] * s[1] * s[2] > 0 else (2, 1, 0)
                self.face([indices[s, i] for i in order], mat)

    def quad(self, points, mat, uv=None):
        self.face(self.add(points), mat, uv)

    def grid(self, rows, mat, loop=True, caps=False, smooth=True, wrap=False, uv_grid=None):
        """Sweep contours. A row winds counterclockwise around the path tangent."""
        rings = [self.add(row) for row in rows]
        n = len(rings[0])
        if wrap:
            rings.append(rings[0])
        v = 0
        for i, (a, b) in enumerate(zip(rings, rings[1:])):
            m = mat[i] if isinstance(mat, (tuple, list)) else mat
            reference = self.vertices
            h = sum((reference[p] - reference[q]).length for p, q in zip(a, b)) / n
            u = 0
            for j in range(n if loop else n - 1):
                k = (j + 1) % n
                w = (reference[a[j]] - reference[a[k]]).length
                uv = ((u, v), (u + w, v), (u + w, v + h), (u, v + h))
                if uv_grid is not None:
                    uv = (uv_grid[i][j], uv_grid[i][j + 1],
                          uv_grid[i + 1][j + 1], uv_grid[i + 1][j])
                self.face((a[j], a[k], b[k], b[j]), m, uv, smooth)
                u += w
            v += h
        if caps:
            m0, m1 = (mat[0], mat[-1]) if isinstance(mat, (tuple, list)) else (mat, mat)
            # Isolate planar end normals from the curved surface.
            for ring, m in [(rings[0][::-1], m0), (rings[-1], m1)]:
                self.face(self.add(self.vertices[j] for j in ring), m)

    def turn(self, center, axis, profile, mat, n=16, caps=True, span=None, wrap=False, smooth=True):
        """Revolve (distance along axis, radius) pairs."""
        u, v, w = frame(axis)
        a, b = span or (0., tau)
        basis = [u * cos(a + (b - a) * i / n) + v * sin(a + (b - a) * i / n)
                 for i in range(n + (1 if span else 0))]
        c = Vector(center)
        rows = [[c + w * t + d * r for d in basis] for t, r in profile]
        self.grid(rows, mat, not span, caps and not wrap and not span, smooth, wrap)

    def rod(self, a, b, radius, mat, n=12, end=None, caps=True):
        d = Vector(b) - Vector(a)
        self.turn(a, d, [(0., radius), (d.length, end if end is not None else radius)],
                  mat, n, caps, smooth=n > 6)

    def tube(self, path, radius, mat, n=8, bend=0, caps=True):
        path = rounded_path(path, bend) if bend else [Vector(p) for p in path]
        rings = []
        u, _, prev = frame(path[1] - path[0])
        for i, p in enumerate(path):
            w = (path[min(len(path) - 1, i + 1)] - path[max(0, i - 1)]).normalized()
            u = prev.rotation_difference(w) @ u
            v = w.cross(u)
            rings.append([p + radius * (u * cos(tau * j / n) + v * sin(tau * j / n))
                          for j in range(n)])
            prev = w
        self.grid(rings, mat, caps=caps)

    def ring(self, center, axis, major, minor, mat, n=32, steps=6):
        self.turn(center, axis,
                  [(minor * sin(tau * i / steps), major + minor * cos(tau * i / steps))
                   for i in range(steps)], mat, n, wrap=True)

    def finish(self, collection, placement=None, pivot=O, interactive=False):
        mesh = bpy.data.meshes.new(self.name)
        mesh.from_pydata([p - pivot for p in self.vertices], [], self.faces, shade_flat=False)
        for material in self.slots:
            mesh.materials.append(self.palette[material])
        mesh.polygons.foreach_set("material_index", self.materials)
        mesh.polygons.foreach_set("use_smooth", self.smooth)
        mesh.uv_layers.new(name="UVMap").data.foreach_set("uv", self.uvs)
        mesh.update()
        obj = bpy.data.objects.new(self.name, mesh)
        collection.objects.link(obj)
        placement = placement if placement is not None else Matrix.Identity(4)
        obj.matrix_world = placement @ Matrix.Translation(pivot)
        if interactive:
            obj["falx_key"] = self.name
        return obj


def light(collection, name, pos, rgb, watts, radius=.09, target=None, angle=pi / 3):
    data = bpy.data.lights.new(name, type="SPOT" if target is not None else "POINT")
    data.color = rgb
    data.energy = watts
    data.shadow_soft_size = radius
    obj = bpy.data.objects.new(name, data)
    obj.location = pos
    if target is not None:
        obj.rotation_euler = (Vector(target) - Vector(pos)).to_track_quat("-Z", "Y").to_euler()
        data.spot_size = angle
        data.spot_blend = .72
    obj["falx_key"] = name
    collection.objects.link(obj)
    return obj

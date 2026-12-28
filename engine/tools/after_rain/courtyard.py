"""The garden gate at the end of Hidden Alley. Blender metres, Z up.

Call build_courtyard() after loading the original scene and before collecting
bake objects. The only files written by this hook are rebuildable maps under
build/verification/after-rain/yard. No selected object or active tool is needed.
"""
from math import asin, cos, exp, pi, sin, sqrt
from pathlib import Path
from random import Random
import sys

import bpy
from mathutils import Vector

if __name__ == "__main__":
    sys.dont_write_bytecode = True
    sys.path.insert(0, str(Path(__file__).resolve().parent))

from courtyard_materials import OAK_BORDER, OAK_WIDTH, STILE_WIDTH, STONE_SIZE, TRIM, WALL_SIZE, palette
from courtyard_details import flowers, skyline
from shop_geometry import Parts, Y, light

# The original wall runs from -4 to +4 at Y=14. The gate is deliberately
# offset, with clearance for both the old urn and the electrical cabinet.
CENTER = .37
SILL = .272
SPRING = 2.46
HALF_OPENING = .90
RISE = .44
RADIUS = (HALF_OPENING ** 2 + RISE ** 2) / (2 * RISE)
ORIGIN = SPRING + RISE - RADIUS
ANGLE = asin(HALF_OPENING / RADIUS)
SWATCH = {key: (i % 4, i // 4) for i, key in enumerate(TRIM)}


class Courtyard(Parts):
    """Keep the many small metal, pottery and plant details in one draw."""

    def face(self, indices, mat, uv=None, smooth=False):
        if mat in SWATCH:
            i, j = SWATCH[mat]
            # Map each face inside a chip, with a wide gutter for the mip chain.
            # A local projection also works on the turned parts' cap polygons.
            p = [self.vertices[k] for k in indices]
            normal = (p[1] - p[0]).cross(p[2] - p[0])
            axis = max(range(3), key=lambda k: abs(normal[k]))
            u, v = ((1, 2), (0, 2), (0, 1))[axis]
            a, b = min(q[u] for q in p), min(q[v] for q in p)
            w = .15 / max(.12, max(q[u] for q in p) - a)
            h = .15 / max(.12, max(q[v] for q in p) - b)
            uv = [(.05 + i * .25 + (q[u] - a) * w, .05 + j * .25 + (q[v] - b) * h)
                  for q in p]
            mat = "trim"
        super().face(indices, mat, uv, smooth)

    def prism(self, outline, front, back, mat, bevel=0., offset=0., horizontal=False):
        """Extrude an XZ profile. Inset the front arris along each edge normal."""
        p = [Vector(q) for q in outline]
        if sum(a.cross(b) for a, b in zip(p, p[1:] + p[:1])) < 0.:
            p.reverse()
        rings = []
        if bevel:
            edges = [(b - a).normalized() for a, b in zip(p, p[1:] + p[:1])]
            normals = [Vector((-e.y, e.x)) for e in edges]
            inset = []
            for i, q in enumerate(p):
                a, b = normals[i - 1], normals[i]
                inset.append(q + (a + b) * (bevel / (1. + a.dot(b))))
            rings.append(self.add((x, front, z) for x, z in inset))
        rings.extend(self.add((x, y, z) for x, z in p) for y in (front + bevel, back))

        def surface(indices):
            a, b, c = (self.vertices[k] for k in indices[:3])
            n = (b - a).cross(c - a)
            axis = max(range(3), key=lambda k: abs(n[k]))
            uv = []
            for k in indices:
                x, y, z = self.vertices[k]
                u = x if axis != 0 else y - 14.
                v = z if axis != 2 else 14. - y
                if mat == "wall":
                    uv.append((.5 + u / WALL_SIZE[0], (v + .2) / WALL_SIZE[1]))
                elif mat == "stone":
                    uv.append((u / STONE_SIZE[0] + offset, (v + .2) / STONE_SIZE[1]))
                elif mat == "slit":
                    uv.append((.5 + (u - CENTER) / .36, (v - SILL) / 2.51))
                else:
                    s, t = (u, v) if horizontal else (v, -u)
                    uv.append(((OAK_BORDER + 1024 * (s / 3.4 + .23 * offset)) / OAK_WIDTH,
                               t / 3.4 + offset))
            self.face(indices, mat, uv)

        surface(rings[0])
        surface(rings[-1][::-1])
        for a, b in zip(rings, rings[1:]):
            for i in range(len(p)):
                surface((a[i - 1], b[i - 1], b[i], a[i]))


def _arc(radius, lo=-ANGLE, hi=ANGLE, steps=24):
    return [(CENTER + radius * sin(t), ORIGIN + radius * cos(t))
            for t in (lo + (hi - lo) * i / steps for i in range(steps + 1))]


def _arch_band(inner, outer, lo=-ANGLE, hi=ANGLE, steps=24):
    return _arc(inner, lo, hi, steps) + _arc(outer, lo, hi, steps)[::-1]


def _loft(p, rows, mat, mirror=False):
    """Join closed cross sections, keeping one UV per corner along the sweep."""
    last = None
    for row in rows:
        points, uv = zip(*row)
        ring = p.add(points)
        if last is None:
            p.face(ring if mirror else ring[::-1], mat)
        else:
            for i in range(len(ring)):
                face = (last[i - 1], last[i], ring[i], ring[i - 1])
                coords = (prev[i - 1], prev[i], uv[i], uv[i - 1])
                if mirror:
                    face, coords = face[::-1], coords[::-1]
                p.face(face, mat, coords)
        last, prev = ring, uv
    p.face(last[::-1] if mirror else last, mat)


def _tread(p, width, y, bottom, top, shift):
    # The bed stays level under the frame. Foot traffic has dished the exposed
    # lip and broken small chips off the rounded nose at different positions.
    upper = top == SILL
    rng = Random(109 if upper else 606)
    chips = ((-.28, .052), (.052, .034), (.41, .05)) if upper else ((-.51, .044), (.18, .072))
    rows = []
    for i in range(41):
        u = width * (i / 20. - 1.)
        hollow = exp(-((u + (.057 if upper else -.085)) / .43) ** 2)
        nick = sum(exp(-((u - x) / r) ** 2) for x, r in chips)
        wear = .011 * hollow + .009 * nick + rng.uniform(0., .004)
        lip = y + .88 * wear + .012 * nick
        high = top - wear
        section = [(lip, bottom), (14.16, bottom), (14.16, top), (y + .23, top),
                   (lip + .043, high + .003), (lip + .017, high),
                   (lip + .005, high - .008), (lip, high - .022)]
        # Continue the stone grain over the curve, including the polished lip.
        rows.append([((CENTER + u, depth, z),
                      ((CENTER + u) / STONE_SIZE[0] + shift, (z + .2 + depth - y) / STONE_SIZE[1]))
                     for depth, z in section])
    _loft(p, rows, "stone")


def _masonry(p):
    rng = Random(223)
    # One continuous concave opening, including the reveals and rear face.
    # The scanner's original red wall is removed, so a lateral view sees depth.
    wall = [(-4., -.16), (CENTER - HALF_OPENING, -.16), *_arc(RADIUS),
            (CENTER + HALF_OPENING, -.16), (4., -.16), (4., 4.5), (-4., 4.5)]
    p.prism(wall, 14., 14.18, "wall")
    p.prism(_arch_band(RADIUS - .012, RADIUS + .35), 13.91, 14.045, "mortar")

    def block(outline, face, cut=.016):
        p.prism(outline, face, 14.028, "stone", cut, rng.random())

    for side in (-1, 1):
        def at(r, h):
            return CENTER + side * r, h

        p.box((CENTER + side * 1.08, 13.964, 1.20), (.384, .112, 2.56), "mortar")
        # Slightly irregular joints, dressed plinth, projecting impost and
        # skewback cut to meet the first radiating stone at the spring line.
        levels = (-.09, .35, .755, 1.16, 1.55, 1.95, 2.075, SPRING)
        for i, (base, top) in enumerate(zip(levels, levels[1:])):
            lip = (.042, .0, .0, .0, .0, .053, .018)[i]
            left = HALF_OPENING + rng.uniform(-.004, .004)
            right = 1.318 + lip + rng.uniform(-.009, .009)
            bottom, high = base + .007, top - .007
            chip = rng.uniform(.009, .035)
            profile = [at(left, bottom), at(right - chip, bottom), at(right, bottom + chip)]
            if i == 6:
                high += .375 * cos(ANGLE)
                profile.extend((at(right, high), at(left + .375 * sin(ANGLE), high),
                                at(left, top - .006)))
            else:
                profile.extend((at(right, high), at(left + .012, high), at(left, high - .014)))
            block(profile, 13.807 - lip + rng.uniform(-.01, .01), .010 if i == 5 else .014)
    for i in range(11):
        a, b = (ANGLE * (2 * j / 11 - 1.) for j in (i, i + 1))
        key = i == 5
        inner = RADIUS - (.027 if key else .0) + rng.uniform(-.003, .003)
        outer = RADIUS + (.424 if key else .374) + rng.uniform(-.008, .008)
        shape = _arch_band(inner, outer, a + .0055, b - .0055, steps=3)
        block(shape, 13.755 if key else 13.803 + rng.uniform(-.013, .013), .013)

    # Two worn treads. The top one meets the leaves, the other reaches the road.
    _tread(p, .985, 13.30, -.105, .117, .43)
    _tread(p, .90, 13.615, .114, SILL, .85)


def _knocker(p, x, z):
    # Raised iron escutcheon, turned brass rose, captive ring and strike boss.
    p.turn((x, 13.946, z + .048), -Y,
           [(0., .079), (.01, .09), (.019, .086), (.024, .074)], "iron", 20)
    p.turn((x, 13.923, z + .048), -Y,
           [(0., .074), (.007, .073), (.012, .066), (.014, .052), (.019, .045)],
           ["patina", "polish", "bronze", "patina"], 20)
    p.rod((x, 13.944, z - .057), (x, 13.896, z - .057), .028, "patina", end=.023)
    p.ring((x, 13.874, z - .003), Y, .062, .012, "bronze", 22, 6)
    p.turn((x, 13.908, z + .056), -Y,
           [(0., .022), (.031, .027), (.047, .025), (.054, .016)], "bronze", 14)
    p.rod((x, 13.857, z + .056), (x, 13.85, z + .056), .013, "polish", n=8)


def _meeting_stile(p, side, radius, offset):
    # Heights in metres, then left and right clearances from the centre in mm.
    # The old leaves pinch together by the latch and near the head. The two
    # worn edges follow independent grain and have a small bow in depth.
    samples = (
        (.281, 33, 30), (.298, 31, 27), (.338, 32, 27), (.421, 29, 26),
        (.53, 27, 26), (.72, 21, 28), (.81, 20, 28), (.84, 22, 27),
        (.93, 21, 25), (1.09, 23, 19), (1.22, 20, 15), (1.269, 17, 14),
        (1.305, 16, 11), (1.365, 15, 12), (1.402, 16, 16), (1.526, 19, 24),
        (1.734, 22, 28), (1.826, 23, 28), (1.852, 25, 29), (1.91, 25, 27),
        (2.08, 28, 20), (2.194, 29, 19), (2.38, 23, 21), (2.482, 17, 21),
        (2.54, 16, 22), (2.606, 17, 20), (2.72, 23, 20), (2.80, 26, 21),
    )
    rows = []
    start = OAK_WIDTH - (2 if side < 0 else 1) * STILE_WIDTH
    for height, left, right in samples:
        gap = .001 * (left if side < 0 else right)
        bow = .003 * sin(3.2 * height + side) + .0008 * sin(19 * height)
        section = ((gap, 14.017, 10), (gap, 13.948 + bow, 43),
                   (gap + .004, 13.940 + bow, 46), (gap + .013, 13.936 + bow, 50),
                   (.134, 13.936, 97), (.144, 13.946, 103), (.144, 14.017, 118))
        row = []
        for r, depth, texel in section:
            z = ORIGIN + sqrt(radius * radius - r * r) if height == samples[-1][0] else height
            v = z / 3.4 + .06 + .006 * offset
            row.append(((CENTER + side * r, depth, z), ((start + texel) / OAK_WIDTH, v)))
        rows.append(row)
    _loft(p, rows, "wood", mirror=side < 0)


def _doors(p):
    rng = Random(821)
    # Radius at the head rail is concentric with the arch. The small reveal
    # belongs to the door lining, separate from the thickness of the wall.
    panel_radius = RADIUS - .099
    edge = .792
    head = asin(edge / panel_radius)
    p.prism(_arc(panel_radius + .008, -head, head) + _arc(RADIUS + .004)[::-1],
            13.869, 14.11, "wood", .012, .14)
    p.prism(_arch_band(panel_radius + .032, panel_radius + .072, -head, head),
            13.844, 13.876, "wood", .006, .73)
    for side in (-1, 1):
        def join(a, b, z0, z1, front, back, bevel=.007, across=False):
            # Rails, stiles and raised fields are individually shaped. The top
            # field and the arched head rail share the same radius.
            def contour(z):
                if z > 0.:
                    return [(CENTER + side * x, z) for x in (a, b)]
                # On narrow stiles a dense contour would run back over the
                # miter at the corner of the bevel.
                steps = max(2, round((b - a) * 18))
                return [(CENTER + side * x, ORIGIN + sqrt(z * z - x * x))
                        for x in (a + (b - a) * i / steps for i in range(steps + 1))]

            shape = contour(z0) + contour(z1)[::-1]
            p.prism(shape, front, back, "wood", bevel, rng.random(), across)

        join(.8, .902, SILL - .03, SPRING + .003, 13.871, 14.125, .012)
        join(.814, .854, SILL, SPRING - .012, 13.846, 13.873, .006)
        # Stop the backing board at the rebate. The meeting stiles determine
        # the optical depth of the gap, including when viewed obliquely.
        join(.107, .75, SILL + .009, -panel_radius, 14.008, 14.055)
        _meeting_stile(p, side, panel_radius, rng.random())
        join(.679, edge, SILL + .009, -panel_radius, 13.936, 14.017, .01)
        field_radius = panel_radius - .105
        for z0, z1 in ((SILL + .009, .45), (1.27, 1.39), (2.038, 2.149),
                       (-field_radius, -panel_radius)):
            join(.143, .68, z0, z1, 13.934, 14.013, .008, True)
        for low, high in ((.451, 1.269), (1.391, 2.037), (2.15, -field_radius)):
            join(.149, .674, low, high, 13.963, 14.014, .018)
            join(.177, .646, low + .033, high - .033 if high > 0 else high + .033,
                 13.942, 13.976, .019)
        for z in (.35, 2.095):
            # The strap turns back onto a fixed pintle at the lining.
            p.box((CENTER + side * .681, 13.923, z), (.249, .031, .045), "iron", .006)
            x = CENTER + side * .805
            p.box((x, 13.899, z), (.034, .072, .043), "iron", .005)
            p.turn((x, 13.885, z), (0., 0., 1.),
                   [(-.061, .014), (-.055, .021), (-.048, .014), (.048, .014), (.055, .021),
                    (.061, .014)], ["patina", "iron", "iron", "iron", "patina"], 10)
            for r in (.585, .747):
                p.rod((CENTER + side * r, 13.912, z), (CENTER + side * r, 13.9, z),
                      .012, "patina", n=8)
        _knocker(p, CENTER + side * .405, 1.723)

    # A keyhole under one lock rail breaks the perfect left/right repeat.
    x = CENTER + .096
    p.turn((x, 13.94, 1.299), -Y, [(0., .033), (.014, .03), (.021, .023)], "patina", 12)
    p.box((x, 13.916, 1.292), (.008, .008, .028), "iron")
    p.rod((x, 13.923, 1.304), (x, 13.91, 1.304), .008, "iron", n=8)
    # Actual aperture: a recessed luminous interior behind two solid leaves.
    # Keep the undercut confined to the central 36 cm, just above the sill.
    crown = ORIGIN + panel_radius
    p.prism([(CENTER - .18, SILL), (CENTER + .18, SILL),
             (CENTER + .18, SILL + .011), (CENTER + .094, SILL + .011),
             (CENTER + .094, crown), (CENTER - .094, crown),
             (CENTER - .094, SILL + .011), (CENTER - .18, SILL + .011)],
            14.057, 14.08, "slit")


def build_courtyard():
    scene = bpy.context.scene
    for name in ("wall_tripple_standard_01.001", "street_lamp_02.001", "street_lamp_02.002"):
        scene.objects[name].hide_render = True

    collection = bpy.data.collections.new("Rain | garden gate")
    scene.collection.children.link(collection)
    mats = palette()
    gate = Courtyard("Yard | gate", mats)
    _masonry(gate)
    _doors(gate)
    flowers(gate)
    gate.finish(collection)
    city = Parts("Yard | north roofs", mats)
    skyline(city, scene)
    city.finish(collection)

    lamp = light(collection, "yard_threshold", (CENTER, 13.89, .52), (1., .274, .048),
                 4. * pi * .64, .032, (CENTER, 13.31, -.04), .84)
    lamp["range"] = 2.25
    bpy.context.view_layer.update()
    return collection


if __name__ == "__main__":
    build_courtyard()

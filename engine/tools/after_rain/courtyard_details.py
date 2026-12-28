"""Small garden props and occupied rooms, all in Hidden Alley world space."""
from math import cos, sin, tau
from random import Random

import bpy
from mathutils import Matrix, Vector

from shop_geometry import Z


def _leaf(p, start, end, width, mat, rng):
    # The rib arches up and falls away near the tip. Tilt each blade about
    # its rib, as even leaves on the same stem catch different highlights.
    length = end - start
    side = length.cross(Z).normalized() + Z * rng.uniform(-.86, .86)
    normal = side.cross(length).normalized()
    side = length.cross(normal).normalized()
    mid = start.lerp(end, .49) + Z * .012
    root = start.lerp(mid, .52)
    tip = end.lerp(mid, .43)
    rim = p.add((start, root + side * (.71 * width), mid + side * width,
                 tip + side * (.59 * width), end, tip - side * (.52 * width),
                 mid - side * (.95 * width), root - side * (.75 * width)))
    top, bottom = p.add((mid + normal * width * .23, mid - normal * width * .25))
    for i in range(len(rim)):
        p.face((rim[i - 1], rim[i], top), mat, smooth=True)
        p.face((rim[i], rim[i - 1], bottom), "shade")


def _bloom(p, center, axis, size, rng):
    # Cupped petals around a short disk, tilted out towards the available sky.
    right = axis.cross(Z).normalized()
    up = axis.cross(right)
    p.rod(center - axis * .024, center, .007, "bud", n=6, end=.016)
    for i in range(7):
        a = tau * i / 7. + rng.uniform(-.05, .05)
        d = right * cos(a) + up * sin(a)
        flank = axis.cross(d)
        edge = center + size * (d * rng.uniform(.70, .92) + axis * rng.uniform(.28, .52))
        idx = p.add([center, edge - flank * size * .42, edge + d * size * .23,
                     edge + flank * size * .35, center + size * (d * .61 + axis * .13)])
        for j in range(4):
            p.face((idx[j], idx[(j + 1) % 4], idx[4]), "tip" if 1 <= j <= 2 else "petal", smooth=True)
        p.face(idx[:4][::-1], "bud")
    p.rod(center, center + axis * .01, .008, "pollen", n=6)


def flowers(p):
    rng = Random(836)
    for base, scale, height in [((-1.345, 13.39, -.044), .86, 1.315),
                                ((2.046, 13.355, -.051), 1., 1.16)]:
        # Leave the original fern and small empty planter in place.
        profile = [(0., .115), (.031, .116), (.047, .128), (.286, .166),
                   (.29, .182), (.339, .184), (.351, .175), (.349, .16), (.316, .15)]
        p.turn(base, Z, [(z * scale, r * scale) for z, r in profile],
               ["clay", "rim", "clay", "clay", "clay", "rim", "rim", "clay"], 18, caps=False)
        soil = Vector(base) + Z * (.316 * scale)
        p.rod(soil - Z * .02, soil, .151 * scale, "soil", n=18)
        for i in range(10):
            angle = i * 2.4 + rng.uniform(-.41, .41)
            out = Vector((cos(angle), sin(angle), 0.))
            reach = rng.uniform(.11, .28)
            tip = soil + out * reach + Z * ((height - soil.z) * rng.uniform(.55, 1.))
            start = soil + .046 * out
            bend = start.lerp(tip, .61) + out * .052 + out.cross(Z) * rng.uniform(-.064, .064)
            p.rod(start, bend, .008, "stem", 5, end=.005, caps=False)
            p.rod(bend, tip, .005, "stem", 5, end=.003, caps=False)
            for j in range(12):
                t = (j + rng.uniform(.28, 1.)) / 12.6
                point = start.lerp(bend, t / .61) if t < .61 else bend.lerp(tip, (t - .61) / .39)
                a = angle + 2.39 * j + rng.uniform(-.57, .57)
                direction = Vector((cos(a), sin(a), rng.uniform(-.41, .53)))
                end = point + direction * rng.uniform(.08, .175)
                _leaf(p, point, end, rng.uniform(.028, .056),
                      rng.choice(("leaf", "leaf", "leaf", "shade", "shoot")), rng)
            axis = Vector((out.x * .7, -.75 + out.y * .54, rng.uniform(.31, 1.))).normalized()
            _bloom(p, tip, axis, rng.uniform(.024, .042), rng)
            if i % 3 == 0:
                twig = tip + out * .042 + Z * rng.uniform(-.037, .038)
                p.rod(tip - Z * .004, twig, .003, "stem", 5, caps=False)
                _bloom(p, twig, (axis + out * .65).normalized(), .023, rng)


def _facade(obj):
    """Recover the physical window grid of Facade018A, 019A or 020A from UV0.

    Each scan contains six courses of six windows centred on integer sixths.
    Use the actual transform, including the reversed U on BG_building_e_004.
    """
    mesh = obj.data
    nodes = obj.material_slots[0].material.node_tree.nodes
    mapping = next(n for n in nodes if n.type == "MAPPING" and n.outputs[0].is_linked)
    repeats = Vector(mapping.inputs["Scale"].default_value[:2]) * 6.
    uv_layer = mesh.uv_layers.active
    to_world = obj.matrix_world
    normal_matrix = to_world.to_3x3().inverted().transposed()
    faces = []
    for face in mesh.polygons:
        if (normal_matrix @ face.normal).normalized().y > -.98:
            continue
        grid = []
        for i in face.loop_indices:
            uv = uv_layer.data[i].uv
            point = to_world @ mesh.vertices[mesh.loops[i].vertex_index].co
            grid.append((uv.x * repeats.x, uv.y * repeats.y, point))
        faces.append(grid)

    def bay(column, floor):
        for grid in faces:
            u, v, _ = zip(*grid)
            if not (min(u) < column < max(u) and min(v) < floor < max(v)):
                continue
            lo = min(grid, key=lambda q: q[0] + q[1])[2]
            right = max(grid, key=lambda q: q[0] - q[1])[2]
            high = max(grid, key=lambda q: q[1] - q[0])[2]
            dx = (right - lo) / (max(u) - min(u))
            dz = (high - lo) / (max(v) - min(v))
            center = lo + dx * (column - min(u)) + dz * (floor - min(v))
            return center, dx if dx.x > 0. else -dx, dz
        raise ValueError(f"No bay ({column}, {floor}) on {obj.name}")

    return bay


def _room(p, bay, column, floor, light, nx, nz, blind):
    center, dx, dz = bay(column, floor)
    right = dx.normalized()
    outward = right.cross(Z).normalized()
    matrix = Matrix((right, -outward, Z)).transposed()
    w, h = dx.length * .647, dz.length * .64

    def frame(u, v, width, height, depth=.20):
        pos = center + right * u + Z * v + outward * (depth / 2 - .01)
        p.box(pos, (width, depth, height), "steel", rot=matrix)

    # A deep steel perimeter and sill return into the existing building.
    for side in (-1, 1):
        frame(side * w / 2, 0., .066, h)
    frame(0., h / 2, w + .10, .085)
    frame(0., -h / 2, w + .15, .092, .29)
    for j in range(1, nx):
        frame(w * (j / nx - .5), 0., .051, h)
    for j in range(1, nz):
        frame(0., h * (j / nz - .5), w, .053)
    for j in range(nz):
        # Leave the top sash dark with the blind drawn in selected flats.
        if blind and j == nz - 1:
            frame(0., h * ((j + .5) / nz - .5), w, h / nz, .12)
            continue
        for i in range(nx):
            uv, panel = [], []
            for u, v in ((i, j), (i + 1, j), (i + 1, j + 1), (i, j + 1)):
                s, t = u / nx, v / nz
                panel.append(center + outward * .105 + right * ((s - .5) * w) + Z * ((t - .5) * h))
                uv.append(((light + .08 + .84 * s) / 3, .07 + .86 * t))
            p.quad(panel, "room", uv)


def _rooftops(p, roofs):
    far, near = roofs
    # The tank legs, mast and exhaust stack terminate on the actual roof decks.
    def roof_z(o):
        return max((o.matrix_world @ Vector(v)).z for v in o.bound_box)

    z = roof_z(far)
    x, y = 8.47, 126.1
    for side in (-1, 1):
        for foot in (-1, 1):
            p.box((x + .84 * side, y + .84 * foot, z + .78), (.14, .14, 1.62), "steel")
        p.rod((x + .84 * side, y - .84, z), (x - .84 * side, y - .84, z + 1.5),
              .059, "steel", n=5)
    p.turn((x, y, z), Z, [(1.45, 1.30), (1.61, 1.35), (4.11, 1.35), (4.14, 1.53),
                           (4.22, 1.53), (4.95, .13), (5.16, .13)], "steel", n=18, smooth=False)
    for level in (1.86, 3.78):
        p.rod((x, y, z + level), (x, y, z + level + .09), 1.39, "steel", n=18, caps=False)
    p.tube([(x + 1.1, y, z + 2.4), (x + 1.8, y, z + 2.4), (x + 1.8, y, z + .19),
            (x + 4., y, z + .19)], .096, "steel", n=6, bend=.23)
    p.box((-.63, 125.5, z + .73), (3.38, 2.34, 1.46), "steel")
    p.box((-.63, 125.5, z + 1.48), (3.62, 2.51, .12), "steel")
    p.rod((-1.1, 125., z + 1.5), (-1.1, 125., z + 6.3), .054, "steel", n=6)
    for h, width in ((4.36, 1.11), (5.6, .71), (5.93, .57)):
        p.box((-1.1, 125., z + h), (2 * width, .065, .074), "steel")
    z = roof_z(near)
    for x, h in ((8.5, 1.63), (9.18, 1.17)):
        p.turn((x, 58.7, z), Z, [(0., .185), (h, .185), (h + .085, .24),
                                  (h + .13, .24)], "steel", n=8)


def _factory_bay(p, wall):
    # The shallow stairwell oriel bears on the horizontal brick course just
    # under the tall factory windows. Only its short return faces the camera.
    corner = [wall.matrix_world @ Vector(v) for v in wall.bound_box]
    x, y, z = map(min, zip(*corner))
    y, z = y + .69, z + .86
    p.box((x - .222, y + .51, z), (.46, 1.02, .716), "steel")
    for side in (-1, 1):
        p.box((x - .24, y + .50, z + side * .36), (.51, 1.136, .046), "steel")
        yy = y + .5 + side * .382
        p.rod((x - .395, yy, z - .36), (x, yy, z - .615), .026, "steel", n=6)
    for k in range(4):
        p.box((x - .46, y + k * .338, z), (.024, .032, .68), "steel")
    for k in range(3):
        p.box((x - .431 + k * .191, y - .017, z), (.031, .04, .66), "steel")
        p.box((x - .24, y - .019, z + (k - 1) * .288), (.40, .044, .03), "steel")
    for i in range(2):
        for j in range(2):
            panel, uv = [], []
            for u, v in ((i, j), (i + 1, j), (i + 1, j + 1), (i, j + 1)):
                panel.append((x - .431 + u * .191, y - .009, z + (v - 1) * .288))
                # Reuse the dim curtain tile for the prominent near return.
                # Its radiance is a little under half that of the middle tile.
                uv.append(((2.08 + u * .42) / 3, .08 + v * .42))
            p.quad(panel, "room", uv)


def skyline(p, scene):
    graph = bpy.context.evaluated_depsgraph_get()
    # Each tuple is an occupied bay, floor and curtain color. Leave all the
    # other original glass intact. The two high rooms read as one long office.
    for name, nx, nz, rooms in (
        ("a_003", 2, 1, [(19, 21, 1), (20, 21, 2), (22, 15, 2)]),
        ("d_002", 1, 3, [(2, 22, 1), (3, 22, 0), (4, 22, 0), (8, 17, 2)]),
        ("e_004", 3, 1, [(14, 8, 0), (10, 10, 2)]),
    ):
        obj = scene.objects["BG_building_" + name].evaluated_get(graph)
        bay = _facade(obj)
        for u, v, color in rooms:
            _room(p, bay, u, v, color, nx, nz, blind=nz > 1 and color != 0)
    _factory_bay(p, scene.objects["wall_tripple_half_01.004"])
    _rooftops(p, (scene.objects["BG_building_e_004"], scene.objects["BG_building_e_002"]))

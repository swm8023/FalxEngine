"""Build the walkable 5 m by 5 m street workshop in a Blender scene.

The local origin is the middle of the sill. +Y points indoors, +Z points up.
Run shop_assets.py first. Import this module with engine/tools/after_rain on
sys.path and call build_shop(). The caller handles world placement and UV1.
"""

from math import cos, pi, radians, sin, tau
from random import Random

import bpy
from mathutils import Euler, Matrix, Vector

from motorcycle import build_motorcycle, fastener
from shop_assets import CACHE, MODELS
from shop_bench import storage, teardown, wall_instruments
from shop_geometry import X, Y, Z, Parts, frame, light
from shop_materials import workshop_materials

# The pivot is on the street side of the jamb. At 156 degrees an inset
# hinge would pull the leading stile through the masonry beside the door.
DOOR_HINGE = Vector((2.22, -.118, 0.))
DOOR_ANGLE = radians(156)
HINGES = (.248, 1.129, 2.091)


def glass(part, x0, x1, z0, z1, y):
    # A single sheet keeps transparent draws independent of the number of bars.
    part.quad([(x0, y, z0), (x1, y, z0), (x1, y, z1), (x0, y, z1)], "glass")


def window(frame, glass_part, x0, x1, z0, z1, columns, rows, y, door=False):
    width, height = x1 - x0, z1 - z0
    glass(glass_part, x0, x1, z0, z1, y)
    for i in range(columns + 1):
        x = x0 + i * width / columns
        major = i in (0, columns) or (not door and i % 4 == 0)
        w = .043 if major else .022
        frame.box((x, y, (z0 + z1) / 2), (w, .052, height + .008), "frames", .004)
        frame.box((x, y - .024, (z0 + z1) / 2), (w * .64, .022, height + .004), "japan", .003)
    for j in range(rows + 1):
        z = z0 + j * height / rows
        w = .04 if j in (0, rows) else .021
        frame.box(((x0 + x1) / 2, y, z), (width, .047, w), "frames", .003)
        frame.box(((x0 + x1) / 2, y - .025, z), (width, .013, .013), "japan", .002)


def facade(collection, m):
    structure = Parts("Shop masonry", m)
    structure.box((0, 2.5, -.071), (5., 5., .142), "floor", .008)
    structure.box((0, 2.5, 3.443), (5., 5., .114), "oldwood", .004)
    for s in (-1, 1):
        structure.box((2.429 * s, 2.586, 1.70), (.142, 4.828, 3.40), "wall", .005)
        structure.box((2.383 * s, .061, 1.71), (.234, .244, 3.52), "wall", .008)
    structure.box((0, 4.932, 1.70), (4.733, .136, 3.4), "wall", .005)
    structure.box((-.85, .069, .342), (2.867, .217, .796), "wall", .006)
    structure.box((.0, .078, 3.293), (4.556, .207, .343), "wall", .003)
    structure.finish(collection)

    p = Parts("Shop lintel and factory sash", m)
    g = Parts("Shop glazing", m)
    for x in (-2.22, .584, 2.22):
        p.box((x, .045, 1.571), (.097, .186, 3.142), "door", .009)
        p.box((x, -.044, 1.57), (.073, .035, 3.132), "frames", .004)
        for side in (-1, 1):
            p.box((x + side * .045, -.047, 1.571), (.011, .034, 3.14), "steel", .002)
    for z, h, depth in [(2.354, .097, .168), (3.117, .102, .212), (3.177, .026, .267)]:
        p.box((0, .031, z), (4.55, depth, h), "frames", .007)
    p.box((0, -.067, 2.346), (4.53, .033, .022), "steel", .003)
    p.box((0, -.09, 3.085), (4.557, .024, .014), "brass", .002)
    p.box((-.815, .038, .752), (2.889, .334, .079), "sill", .011)
    p.box((-.817, -.117, .738), (2.886, .033, .018), "frames", .002)
    window(p, g, -2.172, .534, .799, 2.301, 8, 4, .017)
    window(p, g, -2.178, 2.171, 2.405, 3.062, 13, 2, .023)
    for x in (-2.222, .584, 2.22):
        for z in (.088, .672, 1.51, 2.347, 3.109):
            fastener(p, (x, -.066, z), -Y, .009, "steel")
    # Recessed strike, jamb rebate and the fixed knuckles of the three hinges.
    p.box((.648, -.018, 1.15), (.044, .206, 2.3), "frames", .004)
    p.box((.671, -.106, .963), (.006, .084, .152), "brass", .002)
    p.box((.674, -.118, .963), (.003, .024, .04), "seal", .001)
    for z in HINGES:
        pin = DOOR_HINGE + Z * z
        p.box(pin + .056 * Y, (.089, .011, .201), "alloy", .004)
        for h in (-.05, .05):
            joint = pin + h * Z
            p.rod(joint - .025 * Z, joint + .025 * Z, .018, "brass")
            p.box(joint + .033 * Y, (.022, .046, .037), "brass", .003)
        p.rod(pin - .081 * Z, pin + .081 * Z, .01, "alloy")
    p.finish(collection)
    g.finish(collection)


def entrance(collection, m):
    threshold = Parts("Shop threshold and drain", m)
    threshold.box((1.437, -.087, -.052), (1.729, .22, .101), "sill", .017)
    threshold.box((1.43, -.013, .003), (1.558, .065, .008), "brass", .0025)
    for x in (.717, 1.06, 1.41, 1.78, 2.122):
        fastener(threshold, (x, -.012, .005), Z, .0035, "alloy")
    for y in (-.108, -.139):
        threshold.box((1.437, y, .0), (1.619, .012, .005), "steel", .001)
    threshold.box((1.37, .251, .0007), (1.29, .114, .002), "seal")
    for i in range(49):
        threshold.box((.74 + i * .02615, .251, .003), (.013, .107, .005), "alloy", .001)
    for y in (.195, .307):
        threshold.box((1.37, y, .004), (1.29, .014, .008), "frames", .001)
    threshold.finish(collection)

    door = Parts("shop_door", m)
    # A tall glazed door hung at the right. Both handle sets, the lock and
    # the rain-covered pane share one hinge transform in the runtime.
    door.box((-1.486, 0, 1.155), (.108, .086, 2.292), "door", .006)
    door.box((-.064, 0, 1.155), (.088, .086, 2.292), "door", .006)
    for z, h in [(.087, .155), (.956, .17), (2.244, .114)]:
        door.box((-.77, 0, z), (1.331, .079, h), "door", .005)
    for i in range(9):
        door.box((-1.363 + .1481 * i, .0, .517), (.147, .048, .716), "door", .003)
    window(door, door, -1.43, -.11, 1.043, 2.182, 4, 3, 0, True)
    for z in HINGES:
        door.turn((0, 0, z), Z, [(-.023, .0115), (-.023, .018),
                                  (.023, .018), (.023, .0115)], "brass", 16, wrap=True)
        door.box((-.038, 0, z), (.048, .024, .036), "brass", .003)
    for s in (-1, 1):
        for x in (-1.422, -.119):
            door.box((x, .029 * s, .517), (.036, .03, .709), "bench", .008)
        for z in (.168, .861, 1.037, 2.183):
            door.box((-.77, .034 * s, z), (1.335, .034, .028), "bench", .006)
        for x in (-1.425, -.108):
            door.box((x, .038 * s, 1.613), (.018, .018, 1.137), "bench", .004)
        door.box((-1.484, .044 * s, .937), (.071, .009, .233), "brass", .004)
        for z in (.841, 1.038):
            for x in (-1.508, -1.46):
                door.rod((x, .047 * s, z), (x, .051 * s, z), .004, "steel", 8)
        knob = Vector((-1.484, .046 * s, .963))
        door.turn(knob, Y * s,
                  [(0, .031), (.006, .033), (.012, .029), (.016, .017),
                   (.037, .012), (.052, .017), (.055, .024), (.073, .035),
                   (.085, .035), (.096, .029), (.103, .016)],
                  "brass", 22)
        door.ring(knob + Y * .053 * s, Y, .023, .002, "steel", 18)
        door.rod((-1.484, .047 * s, .89), (-1.484, .052 * s, .89), .006, "seal", 10)
        door.box((-1.484, .05 * s, .881), (.005, .004, .014), "seal")
    # Show slivers of worn oak along the rails and corners.
    rng = Random(271)
    for s in (-1, 1):
        for i in range(83):
            x = rng.uniform(-1.423, -.118)
            z = rng.choice([.156, .879, 1.031, 2.192])
            door.box((x, s * .0401, z + rng.uniform(-.006, .006)),
                     (rng.uniform(.003, .057), .001, rng.uniform(.001, .0045)), "bench")
    install = Matrix.Translation(DOOR_HINGE) @ Matrix.Rotation(DOOR_ANGLE, 4, "Z")
    door.finish(collection, install, interactive=True)


def structure(collection, m):
    p = Parts("Shop roof timbers", m)
    for y in (.288, 1.373, 2.493, 3.633, 4.756):
        p.box((0, y, 3.264), (4.756, .123, .258), "oldwood", .009)
        p.box((0, y, 3.135), (4.756, .172, .023), "frames", .004)
        for s in (-1, 1):
            p.box((s * 2.29, y, 3.184), (.154, .217, .173), "frames", .008)
    for s in (-1, 1):
        for y in (.211, 2.582, 4.732):
            if s < 0 and y == 2.582:
                # The bracket stops above the wall-mounted workbench.
                p.box((s * 2.312, y, 2.93), (.113, .114, .39), "oldwood", .006)
                continue
            p.box((s * 2.312, y, 1.568), (.113, .114, 3.136), "oldwood", .006)
            p.box((s * 2.312, y, .15), (.132, .143, .30), "frames", .005)
        p.box((2.331 * s, 2.5, .093), (.09, 4.71, .186), "oldwood", .005)
    for x in (-1.71, -.37, .968):
        p.box((x, 2.5, 3.365), (.114, 4.76, .062), "oldwood", .004)
    p.box((0, 4.799, .093), (4.632, .13, .186), "oldwood", .006)
    p.finish(collection)

    p = Parts("Shop exposed conduit", m)
    for x, z, r in ((1.96, 3.004, .027), (2.081, 2.985, .046)):
        p.tube([(x, .132, z), (x, 4.437, z), (x, 4.821, z - .30),
                (x, 4.821, .15)], r, "rust", 14, .19)
        for y in (.405, 1.679, 3.447, 4.273):
            p.rod((x, y, z), (x, y + .071, z), r + .007, "alloy")
            p.rod((x, y + .035, z), (x, y + .035, 3.378), .009, "frames")
    for x in (-1.847, -.74):
        p.rod((x, .092, 3.088), (x, 4.758, 3.088), .016, "alloy")
    for x in (-2.306, 2.306):
        p.tube([(x, .104, .316), (x, .104, 2.792), (x, 4.629, 2.792),
                (x, 4.773, 2.659), (x, 4.773, .182)], .012, "steel", 8, .142)
        p.box((x, .131, 1.293), (.103, .108, .181), "frames", .007)
        for z in (1.264, 1.328):
            p.box((x, .078, z), (.034, .032, .049), "ivory", .006, (.23, 0., 0.))
    p.finish(collection)

class Props:
    """Source meshes are prepared once and instanced at their real dimensions."""

    def __init__(self, collection, palette):
        self.collection = collection
        with bpy.data.libraries.load(str(CACHE / "tools.blend")) as (_, loaded):
            loaded.meshes = ["Shop_" + name for name in MODELS]
        self.meshes = dict(zip(MODELS, loaded.meshes))
        for name, mesh in self.meshes.items():
            if mesh is None:
                raise ValueError(f"Missing {name}, run shop_assets.py")
            mesh.materials.append(palette[name])

    def place(self, name, pos, angles=(0., 0., 0.), scale=1., placement=None):
        obj = bpy.data.objects.new("Shop " + name, self.meshes[name])
        self.collection.objects.link(obj)
        local = Matrix.Translation(pos) @ Euler(angles).to_matrix().to_4x4() @ Matrix.Scale(scale, 4)
        obj.matrix_world = placement @ local if placement is not None else local
        return obj


def drawers(p, x, y, z, width, height, rows, finish, ajar=None):
    p.box((x, y + .242, z + height / 2), (width, .477, height), finish, .012)
    step = (height - .059) / rows
    for i in range(rows):
        h = z + .027 + step * (i + .5)
        front = y - (.116 if ajar == i else 0.)
        if i == ajar:
            p.box((x, y - .049, h - step * .34), (width - .059, .139, .013), "oldwood", .002)
            for s in (-1, 1):
                p.box((x + s * (width * .5 - .037), y - .05, h),
                      (.011, .135, step * .83), "oldwood", .003)
        p.box((x, front, h), (width - .036, .032, step - .008), finish, .004)
        p.box((x, front - .018, h), (width * .4, .012, .027), "casting", .0025)
        p.box((x - width * .346, front - .017, h), (.074, .006, .035), "brass", .002)
        p.box((x - width * .346, front - .021, h), (.063, .002, .022), "oldwood")
        p.tube([(x + dx * width, front - d, h) for dx, d in [
            (-.15, .021), (-.15, .047), (.15, .047), (.15, .021)]], .006, "brass", 7, .011)


def crate(p, center, width, depth, height, angle=0):
    matrix = Matrix.Rotation(angle, 3, "Z")
    c = Vector(center)

    def slab(pos, size):
        p.box(c + matrix @ Vector(pos), size, "oldwood", .003, matrix)

    slab((0, 0, .017), (width - .012, depth - .012, .031))
    for s in (-1, 1):
        for i in range(3):
            z = (i + .5) * height / 3.
            slab((0, s * (depth - .014) * .5, z), (width, .014, height / 3. - .008))
            slab((s * (width - .014) * .5, 0, z), (.014, depth - .03, height / 3. - .008))
        for t in (-1, 1):
            slab((s * (width * .5 - .036), t * (depth * .5 - .033), height / 2),
                 (.04, .038, height))


def tin(p, base, radius, height, body, label=False):
    c = Vector(base)
    p.turn(c, Z, [(0, radius * .97), (.004, radius), (height - .006, radius),
                  (height, radius * .96)], body, 14)
    for h in (.009, height - .009):
        p.rod(c + h * Z, c + (h + .004) * Z, radius + .0025, "alloy", 14, caps=False)
    if label:
        # The paper and metal share the same polygon count and radial seam.
        variant = int(abs(c.x + c.z) * 7.1) % 4
        top = 1 - .25 * variant
        bottom = top - .25
        rows = [[c + h * height * Z + (radius + .0008) *
                 (cos(tau * i / 14) * X + sin(tau * i / 14) * Y) for i in range(14)]
                for h in (.213, .716)]
        uv = [[(i / 14, v) for i in range(15)] for v in (bottom + .003, top - .003)]
        p.grid(rows, "label", uv_grid=uv)
    p.rod(c + height * Z, c + (height + .007) * Z, radius * .96, "steel", 14)


def board(p, tools, pose, offset):
    def hang(name, x, z, scale, rotation=(0, 0, 0), depth=.089):
        tools.place(name, (offset + x, -depth, z), rotation, scale, pose)

    # Hooks seat at regular 32 mm pegboard centres. Combination wrenches
    # hang open-end up in descending sizes from paired bent-steel pins.
    for i in range(10):
        x = -.946 + i * .097
        scale = 1.49 - i * .082
        top = 1.888
        hang("combination_wrench", x, top - .1685 * scale, scale, (pi / 2, 0, 0), .076)
        for sign in (-1, 1):
            at = offset + x + sign * .015 * scale
            p.tube([(at, -.064, top - .062 * scale), (at, -.109, top - .062 * scale),
                    (at, -.116, top - .045 * scale)], .0036, "steel", 6, .006)
    for i, (name, x, z, scale) in enumerate([
        ("adjustable_wrench", .104, 1.52, 1.36), ("pliers", .294, 1.582, 1.34),
        ("cross_pein_hammer", .491, 1.44, 1.38), ("flathead_screwdriver", .647, 1.484, 1.22),
        ("cross_pein_hammer", .803, 1.472, 1.1),
    ]):
        hang(name, x, z, scale)
        h = z + [.217, .115, .238, .119, .238][i] * scale
        for side in (-1, 1):
            a = offset + x + side * .023
            p.rod((a, -.062, h), (a, -.126, h), .0054, "alloy", 8)
    hang("screwdrivers_02", -.108, 1.325, 1.04, (pi / 2, 0, 0), .082)
    hang("rusted_hacksaw", -.665, 1.124, 1.22, depth=.10)
    for x in (-.862, -.458):
        p.rod((offset + x, -.053, 1.217), (offset + x, -.128, 1.217), .005, "steel", 8)
    p.box((offset - .112, -.106, 1.358), (.194, .048, .031), "bench", .006)
    for i in range(4):
        x = offset + .324 + i * .122
        p.rod((x, -.06, 1.262), (x, -.147, 1.262), .006, "alloy", 8)
        p.ring((x, -.118, 1.22), Y, .037, .007, "rubber", 16, 5)


LEFT_BENCH = Matrix.Translation((-2.326, 2.33, 0)) @ Matrix.Rotation(pi / 2, 4, "Z")
REAR_BENCH = Matrix.Translation((.342, 4.792, 0))


def hose(p, x, z, radius, loops, finish):
    """An uneven coil on a wall hook, with loose lengths and crimped fittings."""
    p.tube([(x, -.049, z + .054), (x, -.123, z + .057),
            (x, -.143, z), (x, -.216, z), (x, -.223, z + .037)], .009, "alloy", 8, .028)
    p.box((x, -.079, z + .044), (.091, .027, .053), "enamel", .007)
    fastener(p, (x, -.09, z + .043), -Y, .011)
    line = []
    for i in range(loops * 44 + 1):
        t = i / 44
        a = t * tau + 1.47
        r = radius + .013 * sin(6.94 * t) + .007 * cos(2.1 * t)
        line.append(Vector((x + r * cos(a), -.11 - t * .017 - .007 * cos(3 * a),
                            z - radius * 1.14 + r * 1.19 * sin(a))))
    first = [line[0] + Vector((.135, -.005, -.17)),
             Vector((x + radius + .01, -.141, z - radius * 2.77))]
    last = [line[-1] + Vector((-.123, 0, -.127)),
            Vector((x - radius - .014, -.191, z - radius * 2.49))]
    p.tube([*reversed(first), *line, *last], .0095, finish, 7)
    for point in (first[-1], last[-1]):
        p.turn(point, -Z, [(0, .012), (.027, .012), (.035, .015), (.047, .015),
                           (.054, .007), (.074, .006)], "brass", 8)


def drill_board(p, tools, pose):
    # A separate station for bearings and drilling, with its own tools.
    hose(p, -.487, 1.949, .212, 5, "tank")
    tools.place("rusted_hacksaw", (.392, -.123, 1.273), (0., .143, 0.), 1.15, pose)
    for x in (.189, .566):
        p.rod((x, -.06, 1.398 - (x - .392) * .143),
              (x, -.146, 1.398 - (x - .392) * .143), .006, "alloy", 8)
    for i in range(7):
        x = -.038 + i * .115
        scale = .794 + i * .104
        top = 1.976 - .013 * (i % 3)
        tools.place("combination_wrench", (x, -.08, top - .1685 * scale),
                    (-pi / 2, .03 * sin(9 * i), 0), scale, pose)
        p.rod((x, -.053, top - .018 * scale), (x, -.123, top - .018 * scale),
              .006, "steel", 8)
    for x, h, r in ((.944, 1.693, .121), (1.263, 1.82, .093), (1.565, 1.745, .143),
                    (1.295, 1.436, .145), (.956, 1.326, .074)):
        c = Vector((x, -.112, h))
        p.rod(c, c + .057 * Y, .008, "alloy", 8)
        p.ring(c, -Y, r, .013, "alloy", 20, 5)
        p.ring(c, -Y, r * .79, .009, "steel", 20, 5)
        p.rod(c - .019 * Y, c + .009 * Y, .023, "steel", 14)
        for i in range(7):
            d = X * cos(i * tau / 7) + Z * sin(i * tau / 7)
            p.rod(c, c + d * r, .008, "alloy", 6, caps=False)
    p.box((1.361, -.122, 1.123), (.775, .118, .053), "bench", .004)
    for i in range(14):
        h = .155 - .005 * i
        r = .012 - .00049 * i
        c = Vector((1.026 + i * .046, -.137, 1.144))
        p.rod(c, c + Z * h, r, "alloy", 9)
        p.rod(c + Z * h, c + Z * (h + .013), r, "steel", 8, end=.001)


def workbench(collection, m, tools, pose, detail):
    p = Parts("Shop vice bench" if detail else "Shop drill bench", m)
    # Back edge is at y=0 in bench-local coordinates.
    width = 3.72 if detail else 3.854
    for x in (-width * .5 + .071, -.612, .62, width * .5 - .071):
        for y in (-.652, -.063):
            p.box((x, y, .407), (.091, .096, .809), "bench", .006)
            p.box((x, y, .04), (.095, .102, .073), "frames", .004)
    p.box((0, -.355, .851), (width, .711, .127), "bench", .01)
    p.box((0, -.666, .769), (width, .068, .109), "oldwood", .005)
    p.box((0, -.356, .891), (width + .026, .734, .051), "bench", .006)
    for x in (-1.77, -.584, .615, 1.77):
        for z in (.77, .841):
            fastener(p, (x, -.711, z), -Y, .008, "alloy")

    # A serviceable work area below the tool board, then a shelf for tins.
    p.box((0., -.031, 1.527), (width - .086, .064, 1.16), "peg", .006)
    for x in (-width * .48, width * .48):
        p.box((x, -.069, 1.527), (.037, .023, 1.16), "oldwood", .004)
    for h in (.965, 2.112):
        p.box((0, -.069, h), (width - .081, .029, .037), "oldwood", .004)
    for h, depth in [(2.136, .334), (2.661, .294)]:
        p.box((0, -depth * .5, h), (width, depth, .049), "bench", .005)
        p.box((0, -depth, h), (width, .03, .059), "oldwood", .004)
        for x in (-1.57, -.63, .447, 1.452):
            p.tube([(x, -.072, h - .232), (x, -.072, h - .03),
                    (x, -depth + .028, h - .03)], .009, "alloy", 8)
            p.rod((x, -.074, h - .178), (x, -depth + .044, h - .031), .007, "alloy", 8)

    drawers(p, -.995, -.684, .01, .602, .693, 7, "enamel", 5 if detail else None)
    drawers(p, 1.107, -.697, .01, .799, .698, 4, "oldwood")
    crate(p, (-.32, -.452, 0), .441, .352, .284, .13)
    crate(p, (-1.521, -.497, 0), .334, .306, .402, -.163)
    if detail:
        board(p, tools, pose, -.247)
        # The handle extends 86 mm below the mounting plate.
        tools.place("bench_vice_01", (-.59, -.585, .916 - .086 * 1.31), scale=1.31, placement=pose)
        tools.place("vintage_hand_drill", (.726, -.164, 1.251), placement=pose)
        p.box((.726, -.121, 1.527), (.06, .121, .038), "alloy", .005)
        tools.place("small_oil_can_01", (.392, -.469, .916), (0, 0, -.36), 1., pose)
        tools.place("screwdrivers_02", (.075, -.485, .93), (0, 0, -.37), 1., pose)
        tools.place("metal_stool_02", (-.24, -1.002, .0), (0, 0, .31), 1.17, pose)
        tools.place("old_tyre", (1.18, -.895, .0), (0., 0., -.196), 1., pose)
        wall_instruments(p)
        teardown(p)
    else:
        drill_board(p, tools, pose)
        tools.place("old_drill_press", (-1.216, -.391, .916), (0, 0, -.103), 1., pose)
        tools.place("adjustable_wrench", (.418, -.456, .933), (pi / 2, .12, .827), 1., pose)
        tools.place("tongue_groove_pliers", (.751, -.521, .917), (0, 0, -.337), 1., pose)
        tools.place("cross_pein_hammer", (1.332, -.599, .953), (-pi / 2, .0, .218), 1., pose)
        tools.place("metal_stool_02", (.693, -1.31, 0), (0, 0, -.16), 1.22, pose)
        crate(p, (-.327, -.337, .917), .365, .443, .218, -.081)

    rng = Random(761 if detail else 416)
    finishes = ("alloy", "enamel", "green", "rust", "casting", "brass")
    for h, count in [(2.161, 16), (2.686, 12)]:
        for i in range(count):
            x = -1.73 + i * 3.41 / (count - 1)
            if rng.random() < .24:
                continue
            radius = rng.uniform(.057, .094)
            tin(p, (x, rng.uniform(-.182, -.109), h), radius,
                rng.uniform(.12, .281), rng.choice(finishes), i % 3 != 1)
    for x in ([-1.527, -1.288, -.924, .742, 1.047, 1.212, 1.617] if detail
              else [-1.673, .217, .433, .733, 1.272, 1.603]):
        tin(p, (x, rng.uniform(-.324, -.221), .917), rng.uniform(.063, .084),
            rng.uniform(.13, .274), rng.choice(finishes), x < -.954 or x > .732)
    for x in ([-1.591, -.951, .953, 1.317] if detail else [-1.655, -.604, 1.316]):
        tools.place("oil_tin", (x, -.524, .917), (0, 0, rng.uniform(-.42, .42)),
                    rng.uniform(.87, 1.239), pose)
    p.finish(collection, pose)

def reflector(collection, palette, key, upper, aim, size, power, amber):
    p = Parts(key + " shade", palette)
    bulb = Parts(key + "_glow", palette)
    axis = (Vector(aim) - upper).normalized()
    # Thin enamel shell, turned rim and an inner off-white reflector.
    profile = [(0, .039), (.043, .043), (.06, .058), (.066, .095), (.089, .142),
               (.127, .183), (.187, .222), (.214, .249), (.221, .245), (.197, .222),
               (.137, .182), (.095, .139), (.073, .091), (.072, .05)]
    p.turn(upper, axis, [(z * size, r * size) for z, r in profile],
           ["frames", "brass"] + ["enamel"] * 5 + ["steel"] + ["shade"] * 5,
           36, caps=False)
    p.ring(upper + axis * .217 * size, axis, .246 * size, .0041 * size, "brass", 36)
    p.turn(upper, axis, [(-.018, .021), (-.008, .034), (.003, .034),
                         (.011, .029), (.042, .031)], "casting", 16)
    p.rod(upper + .037 * size * axis, upper + .157 * size * axis, .028 * size, "ivory", 16)
    for t in (.073, .095, .118):
        p.ring(upper + t * size * axis, axis, .028 * size, .0033 * size, "brass", 18, 5)
    bulb.turn(upper, axis, [(t * size, r * size) for t, r in [
        (.147, .019), (.167, .025), (.186, .043), (.201, .048),
        (.223, .045), (.241, .032), (.249, .014)]], "bulb", 20)
    p.finish(collection)
    bulb.finish(collection, pivot=upper + axis * .202 * size, interactive=True)
    light(collection, key, upper + axis * .302 * size, amber, power, .068 * size)


def shop_lighting(collection, palette):
    # A cool reflection from across the street grazes the fork through the
    # doorway. Its visibility changes as the opaque bottom rail swings past.
    # The probes already include the sky, so keep this lobe out of both bakes.
    bounce = light(collection, "doorway_bounce", (.97, -.79, 1.08), (.539, .736, 1.),
                   1.42 * 4 * pi, .304, (.804, .814, .355), 1.148)
    bounce["range"] = 3.19
    bounce["falx_realtime_only"] = True
    bounce.data.spot_blend = 1.
    bounce.data.use_shadow = True
    bounce.hide_render = False

    p = Parts("Shop light fittings", palette)
    for key, pos, watts in [("shop_pendant", (.475, .539, 2.416), 113.),
                            ("shop_fill", (.612, 3.33, 2.559), 95.)]:
        c = Vector(pos)
        mount = Vector((c.x, c.y, 3.38))
        p.rod(c - .012 * Z, mount, .008, "rubber", 8)
        p.turn(mount, Z, [(-.086, .021), (-.067, .026), (-.046, .029), (-.011, .061),
                          (-.005, .07), (.014, .07)], "frames", 18)
        for i in range(4):
            p.ring(c + Z * (.026 + i * .011), Z, .011, .003, "brass", 12, 4)
        reflector(collection, palette, key, c, c - Z, 1., watts, (1., .493, .208))

    # A spring-balanced twin-arm inspection lamp clamped to the near bench.
    base = LEFT_BENCH @ Vector((.822, -.469, .916))
    joint = LEFT_BENCH @ Vector((.984, -.409, 1.408))
    end = LEFT_BENCH @ Vector((.483, -.649, 1.951))
    shade = LEFT_BENCH @ Vector((.318, -.704, 1.878))
    p.turn(base, Z, [(0, .117), (.016, .113), (.037, .096), (.051, .044), (.107, .027)],
           "frames", 18)
    start = base + .09 * Z
    for first, last in [(start, joint), (joint, end)]:
        d = last - first
        perp = d.cross(X).normalized()
        for side in (-1, 1):
            shift = perp * .019 * side
            p.rod(first + shift, last + shift, .0095, "frames", 8)
        p.rod(first + d * .18, first + d * .88, .006, "brass", 8)
        u, v, _ = frame(d)
        coil = [first + d * (.22 + i * .423 / 96) +
                .009 * (u * cos(i * pi / 4) + v * sin(i * pi / 4)) for i in range(97)]
        p.tube(coil, .0018, "steel", 5)
    for point in (start, joint, end):
        p.rod(point - .022 * X, point + .022 * X, .034, "casting", 16)
        fastener(p, point + .022 * X, X, .013, "brass")
    p.rod(end, shade, .014, "brass", 10)
    p.tube([base + .012 * Z, base - .131 * Y + .018 * Z,
            base - .349 * X + .244 * Z, base - .331 * X + .452 * Z], .004, "seal", 6, .084)
    p.finish(collection)
    target = LEFT_BENCH @ Vector((-.388, -.369, .972))
    reflector(collection, palette, "shop_task", shade, target, .58, 31., (1., .54, .212))


def build_shop():
    required = CACHE / "tools.blend"
    if not required.is_file():
        raise FileNotFoundError(f"Run python -B engine/tools/after_rain/shop_assets.py to prepare {required}")
    collection = bpy.data.collections.new("SHOP")
    bpy.context.scene.collection.children.link(collection)
    palette = workshop_materials()
    tools = Props(collection, palette)
    facade(collection, palette)
    entrance(collection, palette)
    structure(collection, palette)
    workbench(collection, palette, tools, LEFT_BENCH, True)
    workbench(collection, palette, tools, REAR_BENCH, False)
    storage(collection, palette, tools)
    shop_lighting(collection, palette)
    build_motorcycle(collection, palette)
    return collection

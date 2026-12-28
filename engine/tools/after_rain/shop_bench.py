"""Small fixtures and the disassembled engine on the repair bench."""

from math import cos, pi, sin, tau
from random import Random

from mathutils import Matrix, Vector

from motorcycle import fastener
from shop_geometry import X, Y, Z, Parts


def pressure_gauge(p, point, radius, dial_angle):
    c = Vector(point)
    p.turn(c, -Y, [(-.005, radius * .81), (.026, radius), (.046, radius),
                    (.051, radius * .98), (.053, radius * .85)],
           ["casting", "enamel", "steel", "brass"], 24)
    p.rod(c - .052 * Y, c - .055 * Y, radius * .869, "ivory", 24)
    p.ring(c - .053 * Y, Y, radius * .897, .002, "brass", 24, 5)
    dial = c - .0561 * Y
    for i in range(25):
        angle = pi * (.832 - 1.664 * i / 24)
        v = X * sin(angle) + Z * cos(angle)
        inner = radius * (.59 if i % 4 == 0 else .71)
        p.rod(dial + inner * v, dial + radius * .81 * v, radius * .018,
              "casting" if i > 5 else "tank", 5, caps=False)
    axis = X * sin(dial_angle) + Z * cos(dial_angle)
    p.rod(dial - axis * radius * .17, dial + axis * radius * .656,
          radius * .032, "casting", 6, end=.0007)
    p.rod(dial, dial - .004 * Y, .005, "brass", 8)
    p.rod(c - .021 * Y - .82 * radius * Z, c - .021 * Y - (radius + .023) * Z, .009, "brass", 6)


def wall_instruments(p):
    # Short pipes under the brass pressure gauges connect to the regulator.
    for i, x in enumerate((.99, 1.346)):
        p.box((x, -.097, 1.619), (.218, .064, .621), "bench", .007)
        for dx in (-.084, .084):
            for h in (1.333, 1.906):
                fastener(p, (x + dx, -.129, h), -Y, .005)
        pressure_gauge(p, (x, -.131, 1.799), .074, -.756 + i * 1.243)
        p.rod((x, -.152, 1.706), (x, -.152, 1.361), .011, "brass", 8)
        for h in (1.615, 1.439):
            p.rod((x, -.149, h), (x, -.149, h + .021), .019, "alloy", 8)
        p.rod((x, -.122, 1.51), (x, -.235, 1.51), .017, "brass", 8)
        p.ring((x, -.216, 1.51), Y, .051, .008, "tank", 16, 5)
        for a in range(3):
            angle = tau * a / 3
            c = Vector((x, -.216, 1.51))
            p.rod(c, c + .048 * (X * sin(angle) + Z * cos(angle)), .005, "tank", 6)
        p.tube([(x, -.152, 1.361), (x + .048, -.157, 1.238), (x - .033, -.155, 1.102),
                (.871, -.133, 1.087), (.823, -.078, 1.085)], .007, "rubber", 8, .066)
    # Wall bracket at the other end holds spare sprockets.
    for h, r in ((1.818, .094), (1.536, .111)):
        c = Vector((-1.488, -.11, h))
        p.rod(c, c + .054 * Y, .011, "brass", 8)
        p.ring(c, Y, r, .011, "alloy", 24, 6)
        p.ring(c, Y, r * .56, .004, "steel", 18, 5)
        for j in range(23):
            a = j * tau / 23
            v = cos(a) * X + sin(a) * Z
            p.box(c + r * 1.105 * v, (.012, .015, .014), "alloy", 0., (0, -a, 0))
            if j % 3 == 0:
                p.rod(c, c + v * (r - .006), .005, "casting", 6, caps=False)
        fastener(p, c, -Y, .016)


def teardown(p):
    """A dropped cloth, piston, connecting rod, old plugs, washers and fasteners."""
    # Central work area lies flat. The near edge hangs down over the rail.
    rows = []
    for i in range(27):
        t = i / 26.
        row = []
        for j in range(33):
            u = j / 32.
            x = -.342 + u * .548 + .022 * sin(pi * 2.57 * t + 1.25)
            y = -.854 + .633 * t + .061 * u + .008 * cos(15 * u)
            fold = .0026 * sin(31 * u - 2.7 * t) + .0026 * cos(26 * t + 2 * u)
            relief = (.27 + (1 - sin(pi * u) * sin(pi * t))) * (.006 + fold)
            if y < -.704:
                length = -.704 - y
                angle = min(pi / 2, length / .033)
                drop = max(0, length - .033 * pi / 2)
                y = -.704 - .033 * sin(angle) - .061 * drop * sin(45 * u)
                z = .89 + .033 * cos(angle) - drop + fold * .44
            else:
                z = .919 + relief
            row.append((x, y, z))
        rows.append(row)
    p.grid(rows, "rag", loop=False)
    p.tube([row[0] for row in rows], .0025, "rag", 5)
    p.tube([row[-1] for row in rows], .0025, "rag", 5)

    piston = Vector((-.208, -.429, .927))
    p.turn(piston, Z, [(0, .051), (.012, .054), (.078, .054),
                       (.098, .055), (.104, .054), (.107, .049)], "alloy", 24)
    p.rod(piston + .107 * Z, piston + .108 * Z, .036, "casting", 24)
    for height in (.072, .081, .09):
        p.ring(piston + Z * height, Z, .054, .002, "seal", 24, 5)
    p.rod(piston + .043 * Z - .048 * Y, piston + .043 * Z - .055 * Y, .015, "steel")
    p.rod(piston + .043 * Z - .055 * Y, piston + .043 * Z - .056 * Y, .0115, "seal")

    small = Vector((-.181, -.575, .926))
    big = Vector((-.058, -.633, .926))
    p.rod(small + Z * .011, big + Z * .011, .011, "alloy", 8, end=.016)
    for c, r in ((small, .019), (big, .037)):
        p.turn(c, Z, [(0., r), (.019, r), (.022, r * .932), (.022, r * .71), (0., r * .71)],
               ["steel", "steel", "alloy", "brass", "alloy"], 20, wrap=True)
        p.rod(c + Z * .008, c + Z * .016, r * .705, "casting", 16)

    for j in range(2):
        point = Vector((.048 * j - .127, -.368, .935))
        direction = Vector((.41 - .29 * j, .9, .0)).normalized()
        p.turn(point, direction, [(0, .005), (.006, .006), (.021, .006), (.023, .009),
                                  (.035, .009), (.037, .007), (.062, .007), (.064, .004),
                                  (.078, .004)],
               ["alloy", "alloy", "brass", "steel", "brass", "ivory", "ivory", "steel"], 10)
        for t in range(6):
            p.ring(point + direction * (.042 + .003 * t), direction, .007, .0014, "ivory", 10, 4)
    rng = Random(813)
    for i in range(17):
        x, y = -.396 + rng.random() * .067, -.639 + rng.random() * .284
        c = Vector((x, y, .92))
        if i % 2 == 0:
            p.ring(c, Z, .009, .0028, "alloy", 10, 5)
        else:
            fastener(p, c, Z, .0068, "steel")


def storage(collection, palette, tools):
    """Air receiver, gauges, spare casings and a wooden tyre rack along the right wall."""
    pose = Matrix.Translation((2.33, 3.139, 0.)) @ Matrix.Rotation(-pi / 2, 4, "Z")
    p = Parts("Shop compressor and tyre rack", palette)
    for x in (-.778, .818):
        for y in (-.059, -.403):
            p.box((x, y, .944), (.037, .036, 1.884), "enamel", .005)
        for z in (.84, 1.601):
            p.box((x, -.221, z), (.04, .425, .051), "enamel", .005)
            fastener(p, (x, -.423, z), -Y, .008)
    for z in (.824, 1.594):
        p.box((.024, -.221, z), (1.65, .474, .042), "oldwood", .004)
        p.box((.024, -.447, z), (1.675, .019, .058), "enamel", .004)
    for i, x in enumerate((-.595, -.342, -.118, .102, .35)):
        tools.place("old_tyre", (x, -.24, .846), (0, 0, 1.55 + .045 * sin(i)), 1., pose)
    for i in range(2):
        tools.place("oil_tin", (.666, -.156 - .186 * i, .849), (0, 0, -.185 + .31 * i), 1., pose)
    for i in range(5):
        p.box((-.584 + i * .289, -.215, 1.745), (.261, .34, .255), "oldwood", .003)
        p.box((-.584 + i * .289, -.396, 1.745), (.232, .023, .221), "bench", .008)
        p.box((-.584 + i * .289, -.416, 1.8), (.107, .014, .039), "brass", .002)
        p.box((-.584 + i * .289, -.426, 1.8), (.09, .009, .031), "ivory")
        p.rod((-.584 + i * .289, -.41, 1.716), (-.584 + i * .289, -.444, 1.716), .016, "frames")
    c = Vector((-.12, -.217, .263))
    p.turn(c, X, [(-.496, .043), (-.473, .093), (-.41, .142), (-.358, .154),
                  (.358, .154), (.41, .142), (.473, .093), (.496, .043)], "enamel", 24)
    for s in (-1, 1):
        p.ring(c + .366 * s * X, X, .153, .005, "alloy", 18, 5)
        for t in (-1, 1):
            wheel = c + X * .312 * s + Y * .141 * t - Z * .185
            p.rod(wheel, wheel + Z * .172, .012, "alloy", 8)
            p.rod(wheel - Y * .022, wheel + Y * .022, .078, "rubber", 16)
            p.rod(wheel - Y * .024, wheel + Y * .024, .045, "alloy", 12)
    p.box(c + Z * .163, (.572, .207, .039), "casting", .004)
    p.rod(c - X * .254 + Z * .276, c + X * .049 + Z * .276, .098, "alloy", 16)
    for i in range(8):
        p.ring(c - X * (.019 + .028 * i) + Z * .276, X, .098, .007, "casting", 16, 5)
    p.rod(c + .216 * X + .177 * Z, c + .216 * X + .382 * Z, .079, "alloy", 16)
    p.tube([c + X * .21 + Z * .38, c + X * .32 + Z * .429, c + X * .431 + Z * .175,
            c + X * .434 + Z * .101], .008, "brass", 8, .056)
    pressure_gauge(p, (-.381, -.277, .586), .046, .441)
    p.rod((-.381, -.298, .541), (-.381, -.298, .331), .008, "brass", 8)
    p.finish(collection, pose)

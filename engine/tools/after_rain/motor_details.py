"""Close-up metalwork, controls and residual rain on the roadster."""

from math import cos, pi, sin, tau
from random import Random

from mathutils import Vector

from shop_geometry import X, Y, Z, frame, rounded_path


def cover_bolt(p, c, n, r):
    """A plated washer with a recessed, broached socket."""
    p.rod(c - n * .001, c + n * .0019, r * 1.36, "steel", 10)
    p.rod(c + n * .0015, c + n * .006, r, "chrome", 6)
    p.rod(c + n * .006, c + n * .0062, r * .546, "seal", 6)


def spun_cover(p, origin, axis):
    # Lathe marks need planar UVs centred on the shaft, with a continuous
    # phase across the chamfers and the broad convex face.
    u, v, _ = frame(axis)
    circles, uv = [], []
    seg = 48
    profile = [(.018, .108), (.024, .104), (.028, .101), (.031, .094),
               (.033, .083), (.035, .074), (.036, .066), (.0365, .054),
               (.0367, .036), (.0366, .023)]
    for h, r in profile:
        directions = [(cos(tau * i / seg), sin(tau * i / seg)) for i in range(seg + 1)]
        circles.append([origin + axis * h + (u * a + v * b) * r for a, b in directions[:-1]])
        uv.append([(.5 + r * a / .222, .5 + r * b / .222) for a, b in directions])
    p.grid(circles, "lathe", uv_grid=uv)
    p.face(p.add(circles[-1]), "lathe", uv=uv[-1][:-1])
    p.ring(origin + axis * .028, axis, .1012, .0014, "chrome", 48, 5)
    p.ring(origin + axis * .036, axis, .0683, .0011, "steel", 40, 5)
    # Service plug with its own seal and a broad, recessed screwdriver slot.
    p.turn(origin, axis, [(.036, .023), (.038, .023), (.039, .019),
                          (.041, .019), (.043, .016)], ["seal", "steel", "brass", "steel"], 24)
    p.box(origin + axis * .0433, (.022, .0008, .0025), "casting", 0, (0, .395, 0))


def crankcase(p):
    for x, z, r, depth, large in [(.624, .312, .128, .123, True), (.802, .319, .091, .112, False)]:
        c = Vector((x, 0, z))
        p.rod(c - depth * Y, c + depth * Y, r, "casting", 40)
        for side in (-1, 1):
            axis = Y * side
            o = c + axis * depth
            p.turn(o, axis, [(0., r * .974), (.002, r), (.005, r), (.006, r * .975),
                             (.009, r * .965), (.013, r * .951), (.014, r * .866),
                             (.019, r * .83)],
                   ["steel", "seal", "steel", "alloy", "steel", "alloy", "steel"], 40)
            p.ring(o + .009 * axis, axis, r * .973, .00165, "chrome", 40, 5)
            count = 9 if large else 6
            for j in range(count):
                a = tau * (j + .34) / count
                point = o + .013 * axis + (X * cos(a) + Z * sin(a)) * r * .906
                cover_bolt(p, point, axis, .0065 if large else .00525)
            if large:
                spun_cover(p, o, axis)
            else:
                # A smaller black enamel side cover, cast-in ribs and the
                # amber inspection port distinguish it from the bare clutch.
                p.turn(o, axis, [(.018, .076), (.021, .073), (.025, .071),
                                 (.029, .066), (.031, .058)], "japan", 32)
                p.ring(o + .029 * axis, axis, .0655, .00165, "steel", 32, 5)
                for j in range(4):
                    width = .096 - .007 * j
                    center = o + axis * .031 + (.003 + j * .011) * Z
                    p.box(center, (width, .0055, .0049), "steel", .0018)
                port = o + axis * .031 - .028 * Z - .013 * X
                p.rod(port, port + .005 * axis, .0165, "casting", 18)
                p.ring(port + .004 * axis, axis, .016, .0029, "brass", 20, 5)
                p.rod(port + .005 * axis, port + .0054 * axis, .0115, "amber", 16)


def molded_grip(p, tip, axis):
    up = (Z - axis * axis.dot(Z)).normalized()
    other = axis.cross(up)
    contour = []
    # Four shallow finger saddles in the underside of each throttle grip.
    for i in range(41):
        along = -.13 + .115 * i / 40
        fold = .5 - .5 * cos(tau * i / 10)
        circle = []
        for j in range(16):
            angle = tau * j / 16
            r = .0195 - fold * .0058 * ((1 - cos(angle)) * .5)**1.5
            circle.append(tip + along * axis + r * (up * cos(angle) + other * sin(angle)))
        contour.append(circle)
    p.grid(contour, "rubber")
    p.turn(tip, axis, [(-.154, .015), (-.151, .022), (-.144, .022),
                       (-.141, .019), (-.136, .024), (-.131, .024), (-.129, .019)],
           ["steel", "chrome", "steel", "rubber", "rubber", "rubber"], 18)
    p.turn(tip, axis, [(-.016, .019), (-.012, .022), (-.005, .022),
                       (0, .02), (.004, .021), (.011, .019), (.013, .013)],
           ["rubber", "tread", "rubber", "chrome", "steel", "chrome"], 18)
    for i in range(5):
        p.ring(tip + axis * (-.129 + .0285 * i), axis, .0194, .00125, "tread", 16, 4)
    cover_bolt(p, tip + axis * .013, axis, .005)


def lever(p, side):
    """A forged control with a bent, flattened blade and a safety ball."""
    pivot = Vector((.328, side * .228, 1.043))
    p.rod(pivot - .014 * Z, pivot + .008 * Z, .015, "casting", 24)
    p.rod((.349, side * .206, 1.038), pivot, .014, "casting", 16)
    cover_bolt(p, pivot + .008 * Z, Z, .0056)
    tip = Vector((.371, side * .373, 1.016))
    path = rounded_path([
        pivot, (.309, side * .244, 1.044), (.307, side * .266, 1.041),
        (.323, side * .296, 1.034), (.358, side * .338, 1.021),
        (.367, side * .354, 1.017), tip,
    ], .024, steps=5)
    rings = []
    for i, center in enumerate(path):
        tangent = path[min(len(path) - 1, i + 1)] - path[max(0, i - 1)]
        w = tangent.normalized()
        u = Z.cross(w).normalized()
        v = w.cross(u)
        t = i / (len(path) - 1)
        width = .0051 + .0048 * (1 - t)**2 + .0018 * t**8
        height = .0038 + .0014 * (1 - t)**2 + .0017 * t**8
        rings.append([center + width * cos(tau * j / 14) * u + height * sin(tau * j / 14) * v
                      for j in range(14)])
    p.grid(rings, "chrome", caps=True)
    direction = (path[-1] - path[-2]).normalized()
    ball = .0106
    p.turn(tip, direction,
           [(ball * sin(pi * i / 18), ball * cos(pi * i / 18)) for i in range(-7, 9)],
           "chrome", 20)
    # Cable adjuster, lock nut and weather boot at the perch.
    barrel = pivot + Vector((-.003, -.006 * side, .0))
    axis = Vector((-.91, -.4 * side, -.12))
    p.turn(barrel, axis, [(0., .006), (.013, .006), (.015, .008),
                          (.022, .008), (.024, .005), (.034, .005), (.035, .0055),
                          (.047, .0048)], ["alloy", "steel", "alloy", "brass",
                                           "chrome", "rubber", "rubber"], 12)


def indicators(p, x, y, z, direction):
    axis = direction * X
    lateral = Z.cross(axis)
    for side in (-1, 1):
        c = Vector((x, y * side, z))
        p.rod((x, side * .064, z), c, .0076, "steel", 12)
        p.turn(c, side * Y, [(-.053, .009), (-.043, .01), (-.038, .011),
                              (-.023, .011), (-.021, .013), (-.011, .012)],
               ["alloy", "steel", "rubber", "steel", "casting"], 14)
        p.turn(c, axis, [(-.035, .006), (-.033, .011), (-.028, .017), (-.019, .021),
                         (-.013, .0225), (.003, .023), (.005, .024), (.009, .024),
                         (.011, .023), (.012, .021)],
               ["casting", "japan", "japan", "japan", "japan",
                "chrome", "steel", "chrome", "seal"], 36)
        p.turn(c, axis, [(.011, .021), (.0125, .022), (.016, .0225),
                         (.018, .0221), (.0195, .0214), (.0201, .0205)],
               "resin", 36, caps=False)
        p.ring(c + axis * .0175, axis, .0222, .00061, "resin", 40, 5)
        # Recessed rubber gasket seats the lens in the moulded housing.
        p.turn(c, axis, [(.019, .0208), (.0193, .02156), (.01955, .02167),
                         (.020, .02112), (.0198, .02055)], "seal", 40, wrap=True)
        # Crown, two retaining ribs and a slightly convex prismatic face.
        profile = [(.0195, .02155), (.0209, .02055), (.02155, .0194),
                   (.0218, .0187), (.0215, .0182), (.0222, .0177), (.0223, .0168),
                   (.0220, .01625), (.02255, .0158), (.02367, .012), (.02445, .008),
                   (.0251, .004), (.02533, .0015)]
        rings, uv = [], []
        circle = [(cos(tau * j / 40), sin(tau * j / 40)) for j in range(41)]
        for depth, radius in profile:
            rings.append([c + depth * axis + radius * (a * lateral + b * Z)
                          for a, b in circle[:-1]])
            uv.append([(.5 + radius * a / .044, .5 + radius * b / .044)
                       for a, b in circle])
        p.grid(rings, "indicator", uv_grid=uv)
        p.face(p.add(rings[-1]), "indicator", uv[-1][:-1])
        for s in (-1, 1):
            point = c + axis * .0215 + lateral * .0189 * s
            p.rod(point, point + .00088 * axis, .00166, "steel", 10)
            p.box(point + .00092 * axis, (.00018, .0021, .00037), "seal")


def drops(part, surface, seed):
    """Scattered sessile droplets follow real surface points and normals."""
    rng = Random(seed)
    for point, normal in surface:
        r = .0007 + .0028 * rng.random()**2.4
        part.turn(point, normal, [(-.28 * r, .86 * r), (.22 * r, r),
                                  (.55 * r, .732 * r), (.717 * r, .31 * r)],
                  "bead", 6)


def tank_rain(part, tank):
    rng = Random(726)
    surface = []
    for _ in range(148):
        t = rng.uniform(4., len(tank) - 4.)
        k = int(t)
        x, z, w, h = tank[k].lerp(tank[k + 1], t - k)
        a = rng.uniform(.42, pi - .23)
        if abs(x - .489) < .05 and abs(w * cos(a)) < .05:
            continue
        point = Vector((x, w * cos(a), z + h * sin(a)))
        dx, dz, dw, dh = tank[k + 1] - tank[k]
        n = Vector((0, -w * sin(a), h * cos(a))).cross(Vector((dx, dw * cos(a), dz + dh * sin(a))))
        surface.append((point - n.normalized() * .00024, n.normalized()))
    drops(part, surface, 218)


def fender_rain(part, hub, radius, width, profile):
    rng = Random(631)
    surface = []
    for _ in range(111):
        k = rng.randrange(2, len(profile) - 3)
        y0, dr0 = profile[k]
        y1, dr1 = profile[k + 1]
        t = rng.random()
        a = rng.uniform(.793, 2.369)
        radial = X * cos(a) + Z * sin(a)
        dr = dr0 + t * (dr1 - dr0)
        point = hub + (radius - dr - .00022) * radial + width * (y0 + t * (y1 - y0)) * Y
        normal = radial + Y * ((dr1 - dr0) / ((y1 - y0) * width))
        surface.append((point, normal.normalized()))
    drops(part, surface, 981)

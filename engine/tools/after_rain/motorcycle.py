"""An original, unbadged overhead-valve roadster, in metres.

Local -X is forward, Y is the axle direction, Z is up. Wheels and glass
are separate rigid parts for the runtime. No vehicle mesh is downloaded.
"""

from math import cos, pi, radians, sin, tau

from mathutils import Matrix, Vector

from motor_details import crankcase, fender_rain, indicators, lever, molded_grip, tank_rain
from shop_geometry import O, X, Y, Z, Parts, frame, light

FRONT = Vector((0., 0., .328))
REAR = Vector((1.29, 0., .333))
PLACEMENT = Matrix.Translation((.54, .65, 0.)) @ Matrix.Rotation(radians(40), 4, "Z")
HEAD = Vector((.024, 0., .83))
TAIL = Vector((1.581, 0., .626))
# Parked on the side stand with the fork turned towards the open doorway.
# The yokes pivot around the actual steering head, giving the wheel and
# the light a slight camber as the bars turn.
RAKE = Vector((.384, 0., .923)).normalized()
STEM = FRONT + .061 * X
STEERING = (Matrix.Translation(STEM) @ Matrix.Rotation(radians(28.), 4, RAKE)
            @ Matrix.Translation(-STEM))
FORK = PLACEMENT @ STEERING


def radial(t):
    return X * cos(t) - Z * sin(t)


def fastener(part, p, axis, size=.008, finish="steel"):
    p, w = Vector(p), Vector(axis).normalized()
    part.rod(p, p + w * size * .21, size * 1.24, "alloy", 10)
    part.rod(p + w * size * .19, p + w * size * .98, size, finish, 6)


def tire(part, hub, rear):
    crown = hub.z
    breadth = .061 if rear else .052
    bead = .232 if rear else .242
    # A staggered chevron tread cut into the crown. The centre and shoulder
    # blocks meet at two narrow channels. Sidewalls retain a continuous bead.
    rows, uv = [], []
    edge = [(.205, .997), (.39, .989), (.473, .981), (.50, .970),
            (.52, .925), (.57, .917), (.59, .963), (.63, .956),
            (.77, .927), (.88, .863), (.973, .757), (1, .64)]
    sections = [(-y, h) for y, h in reversed(edge)] + [(0., 1.)] + edge
    count = 48 if rear else 54
    for side, height in sections:
        points, coords = [], []
        for tooth in range(count):
            for phase, groove in [(0., .0039), (.048, .0036), (.072, .00026),
                                  (.13, 0), (.87, 0), (.928, .00026), (.952, .0036)]:
                offset = .21 if tooth % 2 else -.21
                skew = (.16 + .54 * abs(side)) * (.48 if abs(side) > .535 else -1)
                skew += .17 * side + .045 * sin(tooth * 1.57)
                arc = (tooth + phase + skew) / count
                r = bead + (crown - bead) * height - groove * min(1., (1 - abs(side)) * 7)
                y = breadth * (side + offset * cos(tau * phase) * (1 - abs(side)) * .28)
                points.append(hub + Y * y + radial(tau * arc) * r)
                coords.append((tau * arc * crown, y))
        rows.append(points)
        uv.append([*coords, (coords[0][0] + tau * crown, coords[0][1])])
    part.grid(rows, "tread", uv_grid=uv)
    for side in (-1, 1):
        normal = side * Y
        # Wind down toward the bead. Blender previews can shade either face,
        # but the game culls the inward surface on both sides of a tyre.
        sidewall = [(breadth, bead + (crown - bead) * .64), (breadth * .977, bead + .033),
                    (breadth * .895, bead + .018), (breadth * .74, bead + .007),
                    (breadth * .71, bead + .001), (breadth * .47, bead - .004)]
        part.turn(hub, normal, sidewall, "rubber", count * 7, caps=False)
        for offset, radius in [(.74, bead + .006), (.969, bead + .032), (.997, bead + .046)]:
            part.ring(hub + normal * (breadth * offset), normal, radius, .00085,
                      "rubber", 72, 4)
    # Rolled, plated steel rim with a recessed dark spoke well.
    part.turn(hub, Y, [(-.035, bead), (-.032, bead + .004), (-.026, bead + .005),
                       (.026, bead + .005), (.032, bead + .004), (.035, bead),
                       (.035, bead - .006), (.030, bead - .008), (.017, bead - .008),
                       (.013, bead - .014), (-.013, bead - .014), (-.017, bead - .008),
                       (-.030, bead - .008), (-.035, bead - .006)],
              ["steel"] * 6 + ["chrome", "steel", "casting", "alloy", "casting",
                               "steel", "chrome", "steel"], 80, wrap=True)


def wheel(part, hub, rear=False):
    tire(part, hub, rear)
    # Wide drum, raised covers, grease seals and a pair of spoke flanges.
    drum = .097 if rear else .086
    part.turn(hub, Y, [(-.052, drum * .75), (-.05, drum - .003), (-.046, drum),
                       (-.037, drum), (-.035, drum - .013), (.035, drum - .013),
                       (.037, drum), (.046, drum), (.05, drum - .003), (.052, drum * .75)],
              "alloy", 48)
    for s in (-1, 1):
        n = Y * s
        part.turn(hub, n,
                  [(.048, drum * .81), (.052, drum * .81), (.056, drum * .68),
                   (.061, .034), (.063, .027), (.069, .025), (.07, .018)],
                  "alloy", 32)
        part.ring(hub + n * .05, n, drum * .89, .00165, "steel", 40, 5)
        part.rod(hub + n * .069, hub + n * .097, .0175, "casting", 18)
        for i in range(10):
            direction = radial(tau * i / 10)
            p = hub + n * .051 + direction * (drum * .865)
            part.rod(p, p + n * .0035, .0038, "steel", 6)
        # Two-cross lacing. Alternating tangents and opposite sides share the
        # same wheel centre, each spoke enters a separate nipple in the rim.
        for i in range(18):
            angle = tau * (i * 2 + (s > 0)) / 36
            phase = 1 if i % 2 else -1
            start = hub + radial(angle + .63 * phase) * (drum - .007) + n * (.038 + .004 * phase)
            end = hub + radial(angle) * (.219 if rear else .229) + n * .006
            d = (end - start).normalized()
            part.rod(start, end, .00155, "steel", 6, caps=False)
            part.rod(end - .013 * d, end + .001 * d, .00305, "brass", 6)
    stem = hub + radial(.24) * (.22 if rear else .23)
    part.rod(stem, stem - radial(.24) * .023, .003, "brass", 8)
    part.rod(stem - radial(.24) * .020, stem - radial(.24) * .028, .004, "rubber", 8)


def mudguard(part, hub, rear=False):
    a, b = (-.20, 2.88) if rear else (-.43, 2.39)
    width = .082 if rear else .072
    radius = hub.z + (.038 if rear else .033)
    profile = [(-1., .034), (-1., .03), (-.9, .016), (-.62, .006),
               (-.3, .001), (0, 0), (.3, .001), (.62, .006), (.9, .016),
               (1., .03), (1., .034)]
    part.turn(hub, -Y, [(width * y, radius - dr) for y, dr in profile],
              ["steel", "japan", "japan", "japan", "japan", "japan",
               "japan", "japan", "japan", "steel"], 44, span=(a, b))
    part.turn(hub, -Y, [(width * y, radius - dr - .002) for y, dr in reversed(profile)],
              "casting", 44, span=(a, b))
    if not rear:
        fender_rain(part, hub, radius, width, profile)
    for sign in (-1, 1):
        for offset, section, r, mat in [(1., .034, .0024, "steel"), (.925, .019, .0016, "gold")]:
            path = [hub + radial(-a - (b - a) * i / 40) * (radius - section)
                    + Y * width * offset * sign for i in range(41)]
            part.tube(path, r, mat, 5)
        for angle in ((.17, 1.61) if rear else (.13, 2.15)):
            start = hub + Y * (.098 * sign)
            end = hub + radial(-angle) * (radius - .022) + Y * width * sign
            part.rod(start, end, .0045, "alloy", 7)
            fastener(part, end, Y * sign, .005)
    for angle in (a, b):
        path = [hub + radial(-angle) * (radius - dr) + Y * y * width for y, dr in profile]
        part.tube(path, .002, "steel", 5)


def axle(part, hub):
    part.rod(hub - Y * .118, hub + Y * .118, .011, "steel")
    for side in (-1, 1):
        fastener(part, hub + Y * .114 * side, Y * side, .016)


def rear_suspension(part):
    axle(part, REAR)
    for s in (-1, 1):
        # Rear swinging arm and coil-over suspension.
        q = REAR + Y * s * .107
        part.rod((.84, .090 * s, .313), q, .021, "japan", 14)
        part.rod(q - X * .043, q + X * .031, .017, "alloy", 12)
        lower = q - X * .062 + Y * s * .012
        upper = Vector((1.032, .123 * s, .702))
        axis = upper - lower
        d, length = axis.normalized(), axis.length
        part.rod(lower, upper, .011, "chrome")
        part.rod(lower, lower + axis * .47, .0195, "casting", 14)
        u, v, _ = frame(d)
        coil = [lower + axis * (.12 + .69 * i / 126)
                + .026 * (u * cos(tau * i / 14) + v * sin(tau * i / 14)) for i in range(127)]
        part.tube(coil, .0046, "steel", 6)
        for t in (.095, .813):
            part.rod(lower + t * axis, lower + t * axis + .016 * d, .032, "alloy", 18)
        part.turn(lower, d, [(.83 * length, .034), (.91 * length, .034), (.96 * length, .02)],
                  "japan", 16)
        for point in (lower, upper):
            part.rod(point - .024 * Y, point + .024 * Y, .021, "casting", 16)
            fastener(part, point + Y * .024 * s, Y * s, .012)


def fork(part):
    axle(part, FRONT)
    rake = RAKE
    for s in (-1, 1):
        p = FRONT + Y * s * .093
        part.turn(p, rake, [(-.024, .016), (-.019, .022), (.026, .022), (.031, .024),
                            (.18, .025), (.188, .027), (.203, .027), (.207, .022)],
                  "alloy", 24)
        part.rod(p + .20 * rake, p + .43 * rake, .0185, "chrome", 20)
        for d in (.188, .204):
            part.ring(p + d * rake, rake, .026, .0026, "steel", 20)
        part.turn(p, rake, [(.372, .022), (.377, .0285), (.386, .029), (.395, .028),
                            (.555, .031), (.622, .027), (.641, .024), (.676, .023)],
                  ["steel", "chrome", "steel", "japan", "japan", "alloy", "japan"], 24)
        part.rod(p + .673 * rake, p + .695 * rake, .018, "chrome", 12)
        fastener(part, p + .695 * rake, rake, .016)
        for d in (.422, .567, .626):
            part.rod(p + d * rake, p + (d + .014) * rake, .032, "casting", 22)
    # Both yokes clamp around the steering head.
    for t in (.46, .65):
        middle = FRONT + t * rake
        part.box(middle + X * .027, (.108, .204, .029), "casting", .012, (0, .394, 0))
    part.rod(FRONT + .395 * rake + .061 * X, FRONT + .699 * rake + .061 * X,
             .036, "japan", 20)

def frame_and_engine(p):
    for s in (-1, 1):
        p.tube([(.321, 0, .8), (.413, .029 * s, .56), (.399, .071 * s, .281),
                (.472, .073 * s, .164), (.804, .075 * s, .166), (.894, .071 * s, .30),
                (.83, .063 * s, .676), (.571, .063 * s, .725), (.33, .019 * s, .876)],
               .017, "japan", 12, .065)
        p.tube([(.875, .071 * s, .29), (1.048, .103 * s, .615),
                (1.23, .103 * s, .712), (1.148, .102 * s, .729),
                (.829, .082 * s, .687)], .015, "japan", 12, .034)
        p.tube([(.81, .065 * s, .667), (.953, .091 * s, .689), (1.10, .114 * s, .695)],
               .018, "casting", 10, .05)
        fastener(p, (.871, .094 * s, .312), Y * s, .016)
    p.tube([(.30, 0, .909), (.771, 0, .746), (.901, 0, .619)], .026, "japan", 14, .1)
    p.box((.696, 0, .27), (.321, .214, .167), "alloy", .042)
    p.box((.707, 0, .191), (.229, .223, .056), "casting", .013)
    crankcase(p)
    # Air-cooled barrel. Dark gaps and worn bare edges remain visible at grazing angles.
    base = Vector((.615, 0, .395))
    up = Vector((-.174, 0, .985)).normalized()
    p.rod(base, base + up * .255, .085, "casting", 26)
    for i in range(13):
        r = .109 + (.009 if i > 8 else 0) - (.005 if i in (0, 1) else 0)
        p.turn(base + up * (.024 + i * .0155), up, [(0, r - .002), (.0018, r),
               (.004, r), (.0056, r - .002)], ["alloy", "steel", "alloy"], 26)
    for s in (-1, 1):
        for dx in (-.044, .044):
            bottom = base + X * dx + Y * s * .089
            p.rod(bottom, bottom + up * .232, .0055, "alloy", 8)
        pushrod = base + Vector((.066, .079 * s, .006))
        p.rod(pushrod, pushrod + up * .257, .008, "chrome", 10)
    p.turn(base, up, [(.218, .103), (.231, .11), (.240, .112),
                      (.250, .108), (.263, .098), (.271, .084)], "alloy", 24)
    p.box(base + up * .266, (.165, .165, .056), "steel", .021, (0, -.175, 0))
    for s in (-1, 1):
        p.rod(base + up * .253 + .10 * Y * s, base + up * .253 + .115 * Y * s,
              .021, "casting", 14)
        # Plug boot and ignition lead.
        p.tube([(.576, .108 * s, .642), (.56, .126 * s, .676),
                (.67, .13 * s, .691), (.714, .063 * s, .65)], .004, "seal", 8, .028)

    # Carburettor, fuel passage, choke, and air cleaner.
    p.rod((.637, 0, .558), (.808, 0, .559), .029, "alloy", 16)
    for x in (.684, .702, .754, .772):
        p.rod((x, 0, .558), (x + .009, 0, .558), .036, "steel", 12)
    p.turn((.728, 0, .494), Z, [(0., .035), (.008, .044), (.036, .044), (.05, .031),
                                 (.103, .033), (.117, .039), (.121, .036)], "alloy", 16)
    p.tube([(.727, 0, .608), (.727, -.036, .676), (.658, -.064, .726)], .0065, "rubber", 8, .035)
    for s in (-1, 1):
        p.turn((.87, 0, .515), Y * s,
               [(0, .094), (.066, .109), (.096, .106), (.11, .094), (.112, .08)],
               "japan", 24)
        p.ring((.87, .111 * s, .515), Y * s, .081, .0026, "gold", 32)
        fastener(p, (.87, .112 * s, .515), Y * s, .009, "brass")


def exhaust_and_controls(p):
    # The header clears the front down-tube, reaches the silencer with a
    # stepped collar and hangs from the rear footrest bracket.
    p.rod((.484, -.06, .586), (.445, -.095, .579), .035, "alloy", 16)
    p.tube([(.467, -.075, .586), (.384, -.117, .563), (.367, -.163, .431),
            (.464, -.175, .182), (.586, -.18, .158), (.971, -.183, .163)],
           .023, "steel", 16, .094)
    p.turn((.886, -.183, .164), (1, 0, .085),
           [(0., .024), (.021, .029), (.036, .029), (.041, .026), (.17, .048),
            (.57, .048), (.592, .042), (.60, .034), (.612, .033)],
           ["alloy", "steel", "alloy", "steel", "steel", "steel", "chrome", "alloy"], 24)
    p.rod((1.495, -.183, .216), (1.503, -.183, .217), .027, "seal", 20)
    for x in (1.10, 1.41):
        z = .164 + (x - .886) * .085
        p.rod((x, -.183, z), (x + .016, -.183, z + .001), .05, "alloy", 22)
    p.rod((1.11, -.156, .187), (.966, -.093, .451), .012, "alloy", 8)

    # The chain passes around the countershaft and a separate rear sprocket.
    for a in (-1, 1):
        p.rod((.814, .091, .314 + a * .034), (1.29, .091, .333 + a * .094),
              .0063, "casting", 6)
    p.rod((1.29, .082, .333), (1.29, .094, .333), .094, "alloy", 32)
    p.ring((1.29, .093, .333), Y, .093, .006, "casting", 36)
    p.box((1.046, .088, .42), (.588, .043, .025), "japan", .008, (0, -.125, 0))

    for s in (-1, 1):
        peg = Vector((.758, .177 * s, .248))
        p.rod((.755, 0., .245), peg + Y * .117 * s, .011, "alloy", 10)
        p.rod(peg, peg + Y * .11 * s, .016, "rubber", 12)
        # Mould each raised rib back into the 16 mm rubber core on both sides.
        for i in range(10):
            a = peg + Y * s * (.006 + .010 * i)
            p.turn(a, Y * s, [(0., .015), (.0015, .018), (.0045, .018), (.006, .015)],
                   "rubber", 12, wrap=True)
        p.rod((.757, .166 * s, .239), (.605, .167 * s, .259), .009, "steel", 8)
        p.rod((.606, .165 * s, .259), (.606, .235 * s, .259), .013, "rubber", 10)
    # Kick-start spindle through the clutch cover, with a dust seal, a
    # stepped sleeve and a plated retaining bolt on the lever's cast boss.
    spindle = Vector((.848, -.137, .312))
    p.turn(spindle, -Y,
           [(0., .013), (.009, .014), (.011, .012), (.012, .01), (.015, .01),
            (.016, .009), (.02, .009), (.021, .014), (.023, .016),
            (.04, .016), (.042, .014), (.043, .011)],
           ["alloy", "steel", "seal", "seal", "steel", "chrome", "casting",
            "steel", "alloy", "steel", "alloy"], 20)
    fastener(p, spindle - .043 * Y, -Y, .008, "steel")
    p.tube([(.857, -.169, .312), (.878, -.210, .312), (.947, -.223, .482),
            (.947, -.293, .482)], .009, "steel", 8, .017)
    p.rod((.947, -.222, .482), (.947, -.301, .482), .014, "rubber")
    # Side stand with a spring and flattened foot touching the shop floor.
    p.rod((.816, -.107, .209), (.749, -.325, .009), .012, "casting")
    p.rod((.819, -.119, .207), (.811, -.175, .132), .005, "steel", 8)
    p.box((.748, -.33, .006), (.072, .046, .012), "casting", .003, (0., 0., -.24))
    fastener(p, (.816, -.109, .209), -Y, .015)


def smooth_sections(points, steps=3):
    """Interpolate hand-shaped longitudinal stations as Catmull-Rom segments."""
    points = [Vector(p) for p in points]
    padded = [points[0], *points, points[-1]]
    rows = []
    for a, b, c, d in zip(padded, padded[1:], padded[2:], padded[3:]):
        for i in range(steps):
            t = i / steps
            rows.append(.5 * (2 * b + (c - a) * t + (2 * a - 5 * b + 4 * c - d) * t**2
                              + (3 * b - a - 3 * c + d) * t**3))
    return [*rows, points[-1]]


def bodywork(p):
    # Station attributes are x, height of section centre, half-width, half-height.
    tank = smooth_sections([
        (.339, .801, .061, .039), (.361, .807, .109, .082),
        (.415, .819, .154, .114), (.486, .819, .176, .128),
        (.579, .815, .171, .126), (.677, .811, .148, .108),
        (.764, .803, .107, .083), (.824, .783, .065, .052),
        (.837, .77, .035, .026),
    ], 4)
    p.grid([[(x, width * cos(tau * i / 48), z + h * sin(tau * i / 48))
             for i in range(48)] for x, z, width, h in tank], "tank", caps=True,
           uv_grid=[[(tau * .146 * i / 48, station.x) for i in range(49)] for station in tank])
    tank_rain(p, tank)

    # Paired hand-lined ovals follow the convex tank, narrowing toward the seat.
    for s in (-1, 1):
        for scale, r in [(.805, .00185), (.736, .00084)]:
            line = []
            for t in range(77):
                a = tau * t / 76
                pos = 15.5 + 14.1 * scale * cos(a)
                i = int(pos)
                x, z, w, h = tank[i].lerp(tank[i + 1], pos - i)
                dy = .77 * scale * sin(a)
                line.append((x, s * (w * (1 - dy * dy)**.5 + .00065), z + h * dy))
            p.tube(line, r, "gold", 6, caps=False)
        # Decorative brass knee guard with inset rubber ribs, no brand insignia.
        origin = Vector((.688, .141 * s, .802))
        axis = Vector((.38, s, -.11)).normalized()
        horizontal = Vector((1., -.38 * s, 0)).normalized()
        vertical = horizontal.cross(axis) * s
        p.turn(origin, axis, [(-.022, .05), (.002, .051), (.005, .049), (.007, .045)],
               "brass", 24)
        p.rod(origin + axis * .006, origin + axis * .010, .043, "rubber", 24)
        for i in range(-3, 4):
            half = (.038**2 - (.010 * i)**2)**.5
            c = origin + axis * .010 + vertical * (.010 * i)
            p.rod(c - horizontal * half, c + horizontal * half, .0028, "tread", 6)

    p.turn((.489, 0, .942), Z, [(0, .043), (.007, .045), (.009, .042),
                                 (.014, .038), (.021, .038), (.024, .034)],
           ["alloy", "chrome", "casting", "steel", "chrome"], 28)
    p.box((.486, 0, .968), (.044, .015, .007), "alloy", .0025)
    p.ring((.489, 0, .963), Z, .037, .0018, "chrome", 28, 5)
    p.ring((.489, 0, .966), Z, .026, .0011, "alloy", 28, 5)
    p.rod((.504, -.012, .97), (.504, .012, .97), .0024, "brass", 8)
    seat = smooth_sections([
        (.769, .778, .049, .019), (.823, .757, .088, .033), (.915, .745, .119, .039),
        (1.038, .749, .136, .043), (1.149, .775, .144, .051),
        (1.261, .791, .137, .055), (1.343, .793, .098, .052),
        (1.375, .792, .034, .034),
    ], 3)
    p.grid([[(x, w * cos(tau * i / 32), z + h * sin(tau * i / 32))
             for i in range(32)] for x, z, w, h in seat], "seat", caps=True)
    for s in (-1, 1):
        p.tube([(x, s * w, z) for x, z, w, h in seat], .0032, "seat", 6)
        p.tube([(x, s * w * .76, z - h * .58) for x, z, w, h in seat], .009, "japan", 8)
        for x, z, w, h in seat[3:-3:2]:
            p.rod((x, s * w * .93, z - .014), (x, s * w, z - .014), .004, "brass", 8)
    for x, z, w, h in seat[4:-2:2]:
        path = [(x, w * cos(pi * i / 18), z + h * sin(pi * i / 18)) for i in range(19)]
        p.tube(path, .0026, "seat", 6, caps=False)
    p.tube([(1.168, -.138, .76), (1.32, -.156, .757), (1.412, -.104, .758),
            (1.412, .104, .758), (1.32, .156, .757), (1.168, .138, .76)],
           .008, "steel", 10, .05)

def steering(p):
    # Continuous chromed handlebar, risers, grip rubbers and two cable levers.
    p.tube([(.427, -.361, 1.023), (.366, -.209, 1.042), (.296, -.122, .988),
            (.296, .122, .988), (.366, .209, 1.042), (.427, .361, 1.023)],
           .0115, "chrome", 20, .065)
    for s in (-1, 1):
        p.rod((.262, .063 * s, .938), (.298, .063 * s, .99), .016, "alloy", 12)
        p.box((.296, .063 * s, .994), (.047, .029, .024), "steel", .006)
        for x in (.283, .309):
            fastener(p, (x, .063 * s, 1.005), Z, .0045)
        u = Vector((.061, s * .152, -.019)).normalized()
        grip = Vector((.427, s * .361, 1.023))
        molded_grip(p, grip, u)
        p.box((.359, s * .204, 1.038), (.055, .046, .045), "casting", .009,
              (0, 0, -.30 * s))
        p.rod((.357, s * .203, 1.051), (.353, s * .203, 1.064), .008, "brass", 10)
        p.box((.354, s * .201, 1.065), (.014, .028, .009),
              "amber" if s < 0 else "japan", .002, (.108 * s, 0., -.25 * s))
        for dx in (-.016, .016):
            fastener(p, (.36 + dx, .203 * s, 1.059), Z, .0033)
        lever(p, s)
        p.tube([(.286, .205 * s, 1.038), (.21, .217 * s, 1.007),
                (.169, .18 * s, .951), (.207, .132 * s, .818),
                (.353, .06 * s, .713), STEERING.inverted() @ Vector((.413, .026 * s, .554))],
               .004, "seal", 7, .085)
    p.tube([(.169, -.18, .951), (.214, -.126, .837), (.225, -.139, .631), (.112, -.142, .51),
            (.046, -.108, .341), (.061, -.063, .319)], .005, "seal", 7, .08)
    p.rod((.056, -.052, .302), (.062, -.066, .324), .008, "alloy", 8)
    fastener(p, (.062, -.066, .324), -Y, .005)
    # Telltale speedometer tilted toward the rider.
    c = Vector((.205, 0, .989))
    axis = Vector((.55, 0, .84)).normalized()
    p.turn(c, axis, [(-.071, .028), (-.047, .044), (-.009, .047), (0, .047), (.002, .044)],
           ["casting", "japan", "chrome", "chrome"], 64)
    p.ring(c - axis * .009, axis, .047, .0014, "steel", 64, 6)
    p.ring(c + axis * .002, axis, .044, .0012, "chrome", 64, 6)
    p.rod(c, c + axis * .0021, .043, "dial", 64)
    u, v, _ = frame(axis)
    for i in range(29):
        angle = -2.32 + i * .164
        d = u * cos(angle) + v * sin(angle)
        p.rod(c + axis * .0025 + d * (.03 if i % 4 == 0 else .034),
              c + axis * .0025 + d * .038, .00083, "ivory", 5)
    p.rod(c + axis * .0032, c + axis * .0032 - .02 * u - .024 * v, .0012, "amber", 5)
    p.rod(c + axis * .002, c + axis * .005, .0045, "chrome", 10)


def headlight(body, head):
    # Steel bucket, rolled bezel, mounting ears and a fluted convex lens.
    body.turn(HEAD, -X,
              [(-.164, .032), (-.152, .053), (-.131, .072), (-.096, .089),
               (-.057, .094), (-.033, .096), (-.025, .094), (-.017, .093)],
              "japan", 88)
    body.turn(HEAD, -X,
              [(-.033, .094), (-.028, .098), (-.023, .099), (-.006, .099),
               (.001, .097), (.005, .093), (.006, .087), (.002, .085), (-.004, .084)],
              ["steel", "chrome", "steel", "chrome", "steel", "chrome", "steel", "seal"], 112,
              caps=False)
    body.ring(HEAD + X * .028, X, .097, .002, "steel", 112, 7)
    # Intersect vertical ridges with a spherical reflector. Geometry rather
    # than a view-dependent decal retains the glints at oblique camera angles.
    rows = []
    for i in range(49):
        dt = (i / 48 - .5) * 1.974
        row = []
        for j in range(109):
            y = (j / 108 - .5) * .171
            z = dt * ((.087**2 - y**2)**.5)
            depth = .002 + .020 * (1 - (y*y + z*z) / .087**2)
            depth += .00105 * sin(j * pi / 3) + .00029 * sin(i * pi / 3)
            row.append(HEAD + Vector((-depth, y, z)))
        rows.append(row)
    # +Y cross +Z points backwards, so flip the row order.
    head.grid(rows[::-1], "head", loop=False,
              uv_grid=[[((v.y / .174) + .5, (v.z - HEAD.z) / .174 + .5)
                        for v in row] for row in rows[::-1]])
    for offset, radius, mat in [(.0, .0857, "seal"), (-.003, .084, "alloy"),
                                (-.004, .083, "chrome")]:
        body.ring(HEAD + X * offset, X, radius, .0013, mat, 112, 6)
    for angle in (.38, 2.77, 4.71):
        pt = HEAD + X * .014 + (.098 * (Y * cos(angle) + Z * sin(angle)))
        fastener(body, pt, pt - HEAD - .014 * X, .004)
    for s in (-1, 1):
        body.tube([(.217, s * .086, .84), (.169, s * .111, .833),
                   (.108, s * .105, .831), (.085, s * .09, .831)],
                  .012, "casting", 8, .015)
        body.rod((.093, s * .076, .83), (.093, s * .115, .83), .017, "alloy")
        fastener(body, (.093, s * .114, .83), Y * s, .011)


def stop_light(body, tail):
    body.box((1.535, 0, .611), (.075, .067, .092), "casting", .01, (0., -.41, 0.))
    body.turn(TAIL, X, [(-.062, .024), (-.026, .048), (-.003, .049), (.003, .047)],
              ["japan", "japan", "steel"], 24)
    tail.turn(TAIL, X, [(.002, .044), (.009, .046), (.022, .043),
                        (.031, .037), (.035, .024)], "tail", 28)
    body.box((1.565, 0, .533), (.009, .175, .083), "japan", .003, (0., -.174, 0.))
    for s in [-1, 1]:
        fastener(body, (1.567, s * .06, .56), X, .005)


def build_motorcycle(collection, palette):
    for name, hub, pose in [("bike_front_wheel", FRONT, FORK), ("bike_rear_wheel", REAR, PLACEMENT)]:
        part = Parts(name, palette)
        wheel(part, hub, hub == REAR)
        part.finish(collection, pose, hub, interactive=True)

    main = Parts("bike_body", palette)
    head = Parts("bike_headlamp", palette)
    tail = Parts("bike_tail_lamp", palette)
    mudguard(main, REAR, True)
    rear_suspension(main)
    frame_and_engine(main)
    exhaust_and_controls(main)
    bodywork(main)
    indicators(main, 1.46, .139, .639, 1)
    stop_light(main, tail)

    # The steering pose is baked into the body. Only the wheels, two lamp
    # faces and light sources need independent runtime transforms.
    first = len(main.vertices)
    mudguard(main, FRONT)
    fork(main)
    steering(main)
    indicators(main, .173, .161, .764, -1)
    headlight(main, head)
    main.vertices[first:] = [STEERING @ p for p in main.vertices[first:]]
    main.finish(collection, PLACEMENT, O, interactive=True)
    head.finish(collection, FORK, HEAD, interactive=True)
    tail.finish(collection, PLACEMENT, TAIL, interactive=True)
    light(collection, "bike_beam", FORK @ (HEAD - .046 * X), (1., .74, .46), 57.,
          .042, FORK @ (HEAD - 2.4 * X - .38 * Z), radians(43))
    stop = TAIL + .072 * X
    target = stop + cos(radians(10)) * X - sin(radians(10)) * Z
    lamp = light(collection, "bike_stop", PLACEMENT @ stop, (1., .044, .009), 2., .036,
                 PLACEMENT @ target, radians(94))
    lamp.data.use_shadow = False

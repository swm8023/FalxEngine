"""Practical additions to the original alley. All positions are Blender world metres."""
from math import cos, sin, tau

import bpy
from mathutils import Matrix, Vector

from shop_geometry import Parts, X, Y, Z


def open_forecourt(scene):
    # Keep the enclosing gate in the reverse view. Reserve the extra camera
    # dolly travel and a clear path for the moving headlights inside it.
    move = Matrix.Translation((0., -1.83, 0.))
    for obj in scene.objects:
        if obj.name == "modular_fire_escape_ladder_bottom.001":
            # Retract the drop ladder to its landing, leaving the alley clear.
            obj.matrix_world = Matrix.Translation((0., 0., 1.04)) @ obj.matrix_world
        if (obj.name.startswith(("large_iron_gate", "concrete_road_barrier"))
                or obj.name in {"wooden_boards", "wooden_boards.002", "wall_tripple_quarter_window_tall_03.006"}):
            if obj.matrix_world.translation.y < -4.:
                obj.matrix_world = move @ obj.matrix_world


def material(name, color, roughness, metallic=0., emission=None):
    mat = bpy.data.materials.new("Shop_" + name)
    inputs = mat.node_tree.nodes["Principled BSDF"].inputs
    inputs["Base Color"].default_value = (*color, 1.)
    inputs["Roughness"].default_value = roughness
    inputs["Metallic"].default_value = metallic
    if emission:
        inputs["Emission Color"].default_value = (*emission[0], 1.)
        inputs["Emission Strength"].default_value = emission[1]
    return mat


def guard(scene, collection, finish):
    """Seat a rain-speckled globe under the existing spun metal reflector."""
    scene.objects["security_light_glass.001"].hide_render = True
    glass = bpy.data.materials.get("Shop_RainGlass")
    glass = glass.copy() if glass else material("Glass", (.83, .78, .66), .28)
    glass.name = "Shop_LanternGlass"
    glass["shop_tile_m"] = .56
    node = glass.node_tree.nodes["Principled BSDF"]
    node.inputs["Transmission Weight"].default_value = 0.
    node.inputs["Alpha"].default_value = .24
    finish["glass"] = glass
    finish["light"] = material("LanternCore", (.85, .65, .35), .2, emission=((1., .61, .22), 10.))
    center = Vector((-1.974, -.099, 0.))
    body = Parts("Loading bay | lamp", finish)
    body.turn(center, Z, [(2.185, .018), (2.195, .06), (2.221, .106), (2.26, .131),
                          (2.317, .145), (2.384, .153)], "glass", 36)
    body.turn(center, Z, [(2.247, .007), (2.254, .029), (2.271, .046),
                          (2.301, .052), (2.333, .044), (2.356, .02)], "light", 24)
    body.turn(center, Z, [(2.17, .027), (2.177, .046), (2.19, .059), (2.199, .061)],
              "iron", 32)
    for height, radius, size in [(2.196, .063, .004), (2.242, .125, .004),
                                 (2.312, .148, .0035), (2.375, .156, .006)]:
        body.ring(center + height * Z, Z, radius, size, "iron")
    for i in range(10):
        axis = Vector((cos(i * tau / 10), sin(i * tau / 10), 0.))
        body.tube([center + r * axis + h * Z for h, r in (
            (2.184, .031), (2.195, .065), (2.224, .113), (2.264, .138),
            (2.318, .149), (2.382, .157))], .003, "iron", 6)
    body.finish(collection)


def under_sill(collection, finish):
    """A shielded tubular work light below the front sill, visible in reflection."""
    finish["diffuser"] = material("SillDiffuser", (.92, .78, .59), .24,
                                  emission=((1., .49, .14), 6.))
    housing = Parts("Workshop | sill light", finish)
    lit = Parts("shop_sill_glow", finish)
    origin = Vector((1.877, 1.50, .684))
    housing.box(origin + .023 * Z, (.087, 1.48, .024), "iron", .004)
    housing.box(origin + Vector((-.042, 0., 0.)), (.012, 1.49, .048), "iron", .003)
    for i in range(4):
        at = origin + (-.726 + .484 * i) * Y
        housing.box(at, (.077, .031, .046), "iron", .003)
        if i < 3:
            lit.rod(at + .014 * Y, at + .47 * Y, .014, "diffuser", 16)
    housing.finish(collection)
    lit.finish(collection, pivot=origin, interactive=True)


def old_garage(scene, collection):
    """Keep the existing reveal. Replace the flat graffiti atlas with a ribbed shutter."""
    scene.objects["rollershutter_window_01_graffiti.001"].hide_render = True
    palette = {key: bpy.data.materials["Shop_" + key]
               for key in ("green", "rust", "frames", "pinstripe", "steel", "sill")}
    # A separate finish retains the atlas of the workshop's baked sill.
    palette["sill"] = palette["sill"].copy()
    palette["sill"].name = "Shop_GarageSign"
    body = Parts("Rear garage | shutter and canopy", palette)
    body.box((4.226, 10., 1.25), (.095, 3.06, 2.55), "frames")
    body.box((4.038, 10., .005), (.58, 3.25, .10), "rust", .006)
    for i in range(27):
        height = .134 + .084 * i
        body.box((4.17, 10., height), (.068, 2.936, .083), "green", .009)
    body.box((4.145, 10., .082), (.094, 2.935, .072), "rust", .005)
    for side in (-1., 1.):
        jamb = 10. + side * 1.47
        body.box((4.11, jamb, 1.252), (.184, .096, 2.45), "frames", .008)
        body.box((4.089, jamb - side * .056, 1.183), (.032, .026, 2.31), "rust", .004)
        for i in range(6):
            p = Vector((4.026, jamb, .18 + i * .408))
            body.rod(p, p - .022 * X, .012, "steel", 6)
        y = 10. + .82 * side
        body.tube([(4.14, y - .118, .314), (4.066, y - .118, .314),
                   (4.066, y + .118, .314), (4.14, y + .118, .314)],
                  .014, "steel", bend=.019)
    body.box((4.025, 10., 2.47), (.39, 3.248, .355), "frames", .026)
    body.box((3.82, 10., 2.47), (.034, 3.124, .267), "sill", .009)
    body.box((3.955, 10., 2.68), (.565, 3.32, .044), "rust", .004, (0., -.093, 0.))
    # Pair of faded gilt pinstripes and a winged hub badge without branding.
    for side in (-1., 1.):
        for i in range(3):
            length = 1.22 - i * .24
            body.box((3.794, 10. + side * (.17 + length * .5), 2.52 - .05 * i),
                     (.022, length, .021), "pinstripe", .003)
    origin = Vector((3.793, 10., 2.47))
    body.ring(origin, X, .096, .014, "pinstripe", 24)
    body.rod(origin - .018 * X, origin + .018 * X, .053, "pinstripe", 6)
    body.finish(collection)


def fixtures(scene, shop):
    collection = bpy.data.collections.new("Rain | street hardware")
    scene.collection.children.link(collection)
    finish = {"iron": material("LanternIron", (.089, .077, .062), .32, .84)}
    guard(scene, collection, finish)
    if shop:
        under_sill(collection, finish)
        old_garage(scene, collection)

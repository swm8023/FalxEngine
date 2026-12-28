"""Fit the new workshop into the existing street, and author the shared light rig."""
import math
import json

import bpy
import bmesh
from mathutils import Matrix, Vector

from common import IBL_STRENGTH, STREET, WORK, write, xyz

SHOP = Matrix.Translation((2., .5, 0.)) @ Matrix.Rotation(-math.pi / 2, 4, "Z")
AXES = Matrix(((1., 0., 0.), (0., 0., 1.), (0., -1., 0.)))


def transform(matrix):
    translation, rotation, scale = matrix.decompose()
    orientation = AXES @ rotation.to_matrix() @ AXES.transposed()
    return dict(position=xyz(translation), rotation=list(orientation.to_euler("XYZ")),
                scale=[scale.x, scale.z, scale.y])


def open_wall(scene):
    # The facade spans several buildings. Freeze its bevels first. Clipping
    # the open wall by half-spaces avoids assumptions about manifold solids
    # and leaves the adjacent wings and the brickwork upstairs untouched.
    wall = scene.objects["wall_tripple_standard_window_02.003"]
    frozen = wall.evaluated_get(bpy.context.evaluated_depsgraph_get()).data.copy()
    wall.modifiers.clear()
    wall.data = frozen
    bm = bmesh.new()
    bm.from_mesh(frozen)
    bm.transform(wall.matrix_world)
    for loc, direction in [((0, -2, 0), (0, 1, 0)), ((0, 3, 0), (0, 1, 0)),
                           ((0, 0, 3.5), (0, 0, 1))]:
        geom = list(bm.verts) + list(bm.edges) + list(bm.faces)
        bmesh.ops.bisect_plane(bm, geom=geom, dist=.00001, plane_co=loc, plane_no=direction)
    cut = []
    for face in bm.faces:
        c = face.calc_center_median()
        if -1.99999 < c.y < 2.99999 and c.z < 3.49999:
            cut.append(face)
    if not cut or len(cut) == len(bm.faces):
        raise ValueError("Shop bay did not intersect the source brick wall")
    bmesh.ops.delete(bm, geom=cut, context="FACES")
    bm.transform(wall.matrix_world.inverted())
    bm.to_mesh(frozen)
    bm.free()
    frozen.update()


def place_shop(scene):
    from shop import build_shop
    open_wall(scene)
    for obj in scene.objects:
        group = obj.users_collection[0].name
        if obj.type not in {"MESH", "CURVE"} or obj.hide_render:
            continue
        corners = [obj.matrix_world @ Vector(v) for v in obj.bound_box]
        a, b = [Vector(list(map(fn, zip(*corners)))) for fn in (min, max)]
        if b.x < 1. or a.x > 7. or a.y >= 3. or b.y <= -3.9 or a.z >= 3.5:
            continue
        if group in {"Decorative", "roller_shutters", "metal_trash_can", "Paralax Interiors"}:
            obj.hide_render = True
        elif group == "factory_building_01" and obj.name != "wall_tripple_standard_window_02.003":
            if b.y > -1.9999 and a.y < 2.99:
                obj.hide_render = True
        elif group == "modular_industrial_pipes_01" and b.x > 2.:
            obj.hide_render = True
    # Preserve the original sculpted downpipe but move the entire run to
    # the far jamb. Raise the connected ventilation system above the lintel.
    for obj in scene.objects:
        group = obj.users_collection[0].name
        if group == "airducts" and not obj.parent:
            obj.location.z += .54
        if group == "modular_metal_gutter" and not obj.parent:
            if -.8 < obj.location.y < .3 and obj.location.x > 1.:
                obj.location += Vector((-.04, -2.35, 0.))
    workshop = build_shop()
    bpy.context.view_layer.update()
    for obj in workshop.all_objects:
        if not obj.parent:
            obj.matrix_world = SHOP @ obj.matrix_world
    bpy.context.view_layer.update()


def add_light(collection, key, location, intensity, color, radius, distance, target=None):
    light = bpy.data.lights.new(key, type="SPOT" if target else "POINT")
    light.color = color
    light.energy = intensity * (4 * math.pi)
    light.shadow_soft_size = radius
    obj = bpy.data.objects.new(key, light)
    obj.location = location
    obj["falx_key"] = key
    obj["range"] = distance
    if target:
        obj.rotation_euler = (Vector(target) - Vector(location)).to_track_quat("-Z", "Y").to_euler()
        light.spot_size = math.radians(148)
        light.spot_blend = .55
    collection.objects.link(obj)


def rig(scene, courtyard, shop):
    world = bpy.data.worlds.new("Rain | dusk")
    scene.world = world
    tree = world.node_tree
    tex = tree.nodes.new("ShaderNodeTexEnvironment")
    tex.image = bpy.data.images.load(str(STREET))
    tree.links.new(tex.outputs["Color"], tree.nodes["Background"].inputs["Color"])
    tree.nodes["Background"].inputs["Strength"].default_value = IBL_STRENGTH

    lights = bpy.data.collections.new("Rain | street fixtures")
    scene.collection.children.link(lights)
    sun = bpy.data.lights.new("Dusk", type="SUN")
    sun.color = (.54, .73, 1.)
    sun.energy = 1.1
    sun.angle = .075
    obj = bpy.data.objects.new("Dusk", sun)
    # Camera/lights look down their local -Z in both Blender and Falx.
    obj.rotation_euler = (AXES.transposed() @ Matrix.Rotation(-.38, 3, "Y")
                          @ Matrix.Rotation(-1.1, 3, "X")).to_euler()
    obj["falx_key"] = "dusk"
    lights.objects.link(obj)
    add_light(lights, "security_light", (-1.974, -.099, 2.27), 5.7, (1., .52, .21),
              .14, 5.6, (-2.07, -.15, .7))
    if shop:
        # Rake the metal tank from behind, leaving the fork out of the
        # hottest part of the beam while light reaches the damp threshold.
        local = Vector((.97, 1.93, 1.37))
        end = Vector((1.65, -1.77, -.08))
        add_light(lights, "shop_spill", SHOP @ local, 12., (1., .405, .095),
                  .155, 6., SHOP @ end)
        lights.objects["shop_spill"].data.spot_size = math.radians(88)
        lights.objects["shop_spill"].data.spot_blend = .79
        add_light(lights, "shop_sill", (1.815, 1.06, .638), 2.45,
                  (1., .45, .123), .32, 4.8, (.83, -.39, -.106))
        lights.objects["shop_sill"].data.spot_size = math.radians(108)
        lights.objects["shop_sill"].data.spot_blend = .87
        add_light(lights, "shop_sill_fill", (1.815, 1.985, .638), 1.65,
                  (1., .531, .186), .45, 4.3, (.76, 1.465, -.093))
        lights.objects["shop_sill_fill"].data.spot_size = math.radians(119)
        lights.objects["shop_sill_fill"].data.spot_blend = .96
    if courtyard:
        # The yard light behind the doors is masked by both steps. A narrow
        # continuation just above the outer nosing picks up the damp apron.
        add_light(lights, "yard_apron", (.385, 13.235, .115), .18,
                  (1., .245, .044), .045, 2.65, (.35, 12.46, -.045))
        lights.objects["yard_apron"].data.spot_size = .86
        lights.objects["yard_apron"].data.spot_blend = .78
    else:
        for key, x in (("gate_left", -1.671), ("gate_right", 2.129)):
            add_light(lights, key, (x, 13.59, 2.65), 3.3, (1., .51, .19), .075, 4.4)
    add_light(lights, "courtyard", (-4.03, 6.96, 4.51), 6.8, (1., .48, .15), .115, 6.)
    # Low, warm raking light from a high window, fading before it reaches
    # the pavement. Separate it from the cool directional dusk key.
    add_light(lights, "treetop", (-3.3, 11.95, 6.9), 43.,
              (1., .648, .31), .48, 7.6, (-.47, 9.56, 4.05))
    lights.objects["treetop"].data.spot_size = math.radians(102)
    lights.objects["treetop"].data.spot_blend = .88
    add_light(lights, "vine_light", (-2.75, 11.31, 6.72), 23.,
              (1., .78, .53), .41, 6.6, (.03, 13.89, 3.77))
    lights.objects["vine_light"].data.spot_size = math.radians(82)
    lights.objects["vine_light"].data.spot_blend = .91
    bpy.context.view_layer.update()


def lights_and_bake(scene):
    records, mixed, exclude = [], [], []
    for obj in scene.objects:
        key = obj.get("falx_key")
        if not key or obj.hide_render:
            continue
        # Proxy lights can cast real-time shadows through the moving door.
        # Their energy is already present in the sky or a physical fixture.
        if (key.startswith("bike_") or key.endswith("_glow") or key == "shop_door"
                or obj.type == "LIGHT" and obj.get("falx_realtime_only", False)):
            exclude.append(obj.name)
        if obj.type != "LIGHT":
            continue
        if obj.name not in exclude:
            mixed.append(obj.name)
        lamp = obj.data
        kind = {"POINT": "point", "SPOT": "spot", "SUN": "directional"}[lamp.type]
        strength = lamp.energy if kind == "directional" else lamp.energy / (4 * math.pi)
        fields = dict(kind=kind, color=list(lamp.color), intensity=strength,
                      cast_shadow=bool(lamp.use_shadow), shadow_bias=.00065)
        if kind != "directional":
            fields.update(source_radius=max(.01, lamp.shadow_soft_size),
                          range=obj.get("range", max(3., min(14., math.sqrt(strength) * 3.1))))
        if kind == "spot":
            fields.update(outer_cone=.5 * lamp.spot_size,
                          inner_cone=.5 * lamp.spot_size * (1. - .6 * lamp.spot_blend))
        rotation = (AXES @ obj.matrix_world.to_3x3().normalized()).to_euler("XYZ")
        records.append(dict(key=key, name=obj.name, position=xyz(obj.matrix_world.translation),
                            rotation=list(rotation), light=fields))
    write(WORK / "lights.json", json.dumps(dict(mixed_lights=mixed, exclude=exclude), indent=2))
    return records


def save_reference(scene):
    # Discard the source file's post-processing, not its authored shaders.
    # This copy is the common world-space input to indirect-light baking.
    # Falx renders the evaluated mesh without a second shader displacement.
    # Keep the normal relief but never push the bake surface through the GLB.
    for material in bpy.data.materials:
        material.displacement_method = "BUMP"
    scene.render.use_compositing = False
    scene.render.engine = "CYCLES"
    scene.render.resolution_x = 1600
    scene.render.resolution_y = 900
    scene.render.resolution_percentage = 100
    bpy.context.preferences.filepaths.save_version = 0
    bpy.ops.wm.save_as_mainfile(filepath=str(WORK / "after_rain.blend"),
                                compress=False, copy=True, relative_remap=False)

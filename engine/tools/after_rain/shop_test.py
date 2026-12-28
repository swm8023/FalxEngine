"""Headless geometry and asset contract checks for the walkable workshop.

Run after shop_assets.py with Blender --factory-startup -noaudio -b
--disable-autoexec --python-exit-code 1 --python engine/tools/after_rain/shop_test.py.
"""

import sys
from math import ceil, degrees, isfinite, radians, sin
from pathlib import Path

import bpy
from mathutils import Matrix, Vector
from mathutils.bvhtree import BVHTree

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parent))

from shop import DOOR_ANGLE, DOOR_HINGE, build_shop
from shop_assets import MODELS
from shop_geometry import X, Z


def verify_door_swing(collection, door):
    """Check the entire arc against the jamb, strike, step and parked bike."""
    def tree(obj, transform):
        mesh = obj.data
        return BVHTree.FromPolygons([transform @ vertex.co for vertex in mesh.vertices],
                                    [tuple(face.vertices) for face in mesh.polygons])

    nearby = {}
    for obj in collection.objects:
        if obj == door or obj.type != "MESH":
            continue
        bounds = [obj.matrix_world @ Vector(v) for v in obj.bound_box]
        if min(v.y for v in bounds) > .1 or max(v.x for v in bounds) < .6:
            continue
        nearby[obj.name] = tree(obj, obj.matrix_world)
    steps = ceil(degrees(DOOR_ANGLE))
    for i in range(steps + 1):
        angle = DOOR_ANGLE * i / steps
        pose = Matrix.Translation(DOOR_HINGE) @ Matrix.Rotation(angle, 4, "Z")
        leaf = tree(door, pose)
        for name, static in nearby.items():
            assert not leaf.overlap(static), f"Door intersects {name} at {degrees(angle):.2f} degrees"


def verify_doorway_bounce(door, lamp, wheel):
    """The open door clears the shaft. Closing it must shade the front wheel."""
    assert lamp.data.type == "SPOT" and lamp.data.use_shadow
    assert lamp.get("falx_realtime_only") and not lamp.hide_render
    delta = wheel.location - lamp.location
    assert delta.length < lamp["range"]
    axis = lamp.matrix_world.to_3x3() @ -Z
    assert delta.angle(axis) < lamp.data.spot_size * .5
    for pose, expected in [(door.matrix_world, False), (Matrix.Translation(DOOR_HINGE), True)]:
        local = pose.inverted()
        for direction in (axis, delta.normalized()):
            ray = local.to_3x3() @ direction
            hit, _, _, index = door.ray_cast(local @ lamp.location, ray, distance=delta.length)
            assert hit == expected
            if hit:
                slot = door.data.polygons[index].material_index
                # Both the panels and the wood trim are opaque.
                assert door.data.materials[slot].name in {"Shop_door", "Shop_bench"}


def verify_wheel(wheel):
    mesh = wheel.data
    heights = [(wheel.matrix_world @ v.co).z for v in mesh.vertices]
    assert abs(min(heights)) < .002, f"{wheel.name} is off the ground"
    # A reversed tyre wall can look correct in a two-sided preview and
    # disappear completely when the engine culls backfaces.
    walls = [face for face in mesh.polygons
             if mesh.materials[face.material_index].name == "Shop_rubber"
             and abs(face.center.y) > .032 and .244 < face.center.xz.length < .285]
    for sign in (-1, 1):
        outside = [face for face in walls if sign * face.center.y > 0]
        area = sum(face.area for face in outside)
        front_area = sum(face.area for face in outside if sign * face.normal.y > 0)
        assert front_area > .88 * area, f"{wheel.name} has an inward sidewall"


def verify_kickstarter(body):
    """Probe the solid connection from the small crankcase to the bent arm."""
    path = [Vector((.848, -.141, .312)), Vector((.848, -.169, .312)), Vector((.875, -.205, .312))]
    for a, b in zip(path, path[1:]):
        for i in range(25):
            p = a.lerp(b, i / 24)
            hit, _, _, _ = body.ray_cast(p + .06 * Z, -Z, distance=.056)
            assert hit, f"Kickstarter mounting gap near {p}"


def validate():
    original = set(bpy.context.scene.objects)
    collection = build_shop()
    bpy.context.view_layer.update()
    assert set(bpy.context.scene.objects) == original | set(collection.all_objects)
    dynamic = {}
    textures = {}
    emissive = set()
    triangles = 0
    for obj in collection.all_objects:
        key = obj.get("falx_key")
        if key:
            assert key not in dynamic and key == obj.name, key
            dynamic[key] = obj
        if obj.type == "LIGHT":
            assert obj.data.energy > 0.
            continue
        mesh = obj.data
        assert obj.type == "MESH" and mesh.uv_layers.active, obj.name
        assert not mesh.validate(), obj.name
        assert all(isfinite(k) for v in mesh.vertices for k in v.co), obj.name
        assert all(isfinite(k) for v in mesh.uv_layers.active.uv for k in v.vector), obj.name
        triangles += len(mesh.loop_triangles)
        for material in mesh.materials:
            nodes = material.node_tree.nodes
            shader = nodes.get("Principled BSDF")
            assert shader, material.name
            if shader.inputs["Emission Strength"].default_value > 0:
                assert key and len(mesh.materials) == 1, obj.name
                emissive.add(key)
            for image in (n.image for n in nodes if n.type == "TEX_IMAGE"):
                path = Path(image.filepath)
                assert path.is_absolute() and path.is_file(), path
                assert textures.setdefault(path.stem.lower(), path) == path, path

    lamps = {"shop_pendant", "shop_task", "shop_fill"}
    assert emissive == {key + "_glow" for key in lamps} | {"bike_headlamp", "bike_tail_lamp"}
    expected = lamps | emissive | {"shop_door", "bike_body", "bike_front_wheel", "bike_rear_wheel",
                                   "bike_beam", "bike_stop", "doorway_bounce"}
    assert set(dynamic) == expected
    door = dynamic["shop_door"]
    assert (door.location - DOOR_HINGE).length < 1e-5
    assert abs(door.rotation_euler.z - DOOR_ANGLE) < 1e-5
    assert "Shop_RainGlass" in door.data.materials
    verify_door_swing(collection, door)
    verify_doorway_bounce(door, dynamic["doorway_bounce"], dynamic["bike_front_wheel"])
    for name in MODELS:
        assert any(o.type == "MESH" and o.data.name == "Shop_" + name for o in collection.objects), name
    for wheel in ("bike_front_wheel", "bike_rear_wheel"):
        verify_wheel(dynamic[wheel])
    verify_kickstarter(dynamic["bike_body"])
    beam, face = dynamic["bike_beam"], dynamic["bike_headlamp"]
    beam_axis = beam.matrix_world.to_3x3() @ -Z
    lens_axis = face.matrix_world.to_3x3() @ -X
    assert beam_axis.dot(lens_axis) > .96
    assert (beam.location - face.location).normalized().dot(lens_axis) > .99
    stop = dynamic["bike_stop"]
    assert stop.data.type == "SPOT" and not stop.data.use_shadow
    assert abs(stop.data.spot_size - radians(94)) < 1e-5
    stop_axis = stop.matrix_world.to_3x3() @ -Z
    assert abs(stop_axis.z + sin(radians(10))) < 1e-5
    assert stop_axis.dot(dynamic["bike_body"].matrix_world.to_3x3() @ X) > .98
    print(f"Workshop verified: {triangles:,} triangles, {len(collection.objects)} objects, "
          f"{len(dynamic)} interactive keys and {len(textures)} unique texture paths.")


if __name__ == "__main__":
    validate()

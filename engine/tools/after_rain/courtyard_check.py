"""Blender regression check for the garden gate, with the original scene open.

From the repository root, run the following command on one line.
    blender -b --factory-startup --disable-autoexec
    build/verification/after-rain/alley/ph_hidden_alley.blend
    --python-exit-code 1 --python engine/tools/after_rain/courtyard_check.py
Only the courtyard's generated maps are written. No project export is needed.
"""
from math import pi
from pathlib import Path
import sys

import bpy
from bpy_extras.object_utils import world_to_camera_view
from mathutils import Vector
import numpy as np

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parent))

import alley
from courtyard import CENTER, SILL, build_courtyard
from courtyard_materials import YARD


def _ray(obj, origin, direction):
    inv = obj.matrix_world.inverted()
    hit, p, _, face = obj.ray_cast(inv @ origin, inv.to_3x3() @ direction)
    if not hit:
        return None, float("inf")
    slot = obj.data.polygons[face].material_index
    return obj.material_slots[slot].name, (obj.matrix_world @ p - origin).length


def _aperture(scene, gate):
    scene.render.resolution_x, scene.render.resolution_y = 1600, 900

    def pixel(x, z):
        p = Vector((CENTER + x, 13.948, z))
        return 1600 * world_to_camera_view(scene, scene.camera, p).x

    # Measure the actual opening, including the warped edges and arched head.
    # Both sides must be timber in front of the recessed source at every height.
    widths, pixels = [], []
    for z in np.linspace(.29, 2.76, 51):
        def trace(dx):
            return _ray(gate, Vector((CENTER + dx, 12.8, z)), Vector((0., 1., 0.)))

        material, depth = trace(0.)
        assert material == "Yard_Lamplight", (z, material)
        edges = []
        for side in (-1, 1):
            lo, hi = 0., .05
            for _ in range(10):
                mid = (lo + hi) / 2.
                if trace(side * mid)[0] == material:
                    lo = mid
                else:
                    hi = mid
            wood, front = trace(side * hi)
            assert wood == "Yard_Oak" and .10 < depth - front < .14, (side, z, wood, front)
            edges.append(side * hi)
        left, right = edges
        widths.append((right - left) * 1000.)
        pixels.append(pixel(right, z) - pixel(left, z))
    assert 22. < min(widths) < 34. and 54. < max(widths) < 66., (min(widths), max(widths))
    assert 823. < pixel(0., 1.3) < 828. and 1.15 < min(pixels) and max(pixels) < 4.
    print(f"1600x900 aperture x={pixel(0., 1.3):.2f} width={min(pixels):.2f}..{max(pixels):.2f} px "
          f"({min(widths):.1f}..{max(widths):.1f} mm)")


def _steps(gate):
    for y, top in ((13.30, .117), (13.615, SILL)):
        def level(x, distance):
            origin = Vector((CENTER + x, y + distance, .45))
            mat, d = _ray(gate, origin, Vector((0., 0., -1.)))
            assert mat == "Yard_Limestone"
            return origin.z - d

        assert abs(level(0., .255) - top) < .001
        wear = level(.72, .066) - level(.0, .066)
        assert .004 < wear < .025, wear
        print(f"Tread at Y={y:.3f} m, centre wear={1000 * wear:.1f} mm")


def _panes(scene, city):
    buildings = [scene.objects["BG_building_" + k] for k in ("a_003", "d_002", "e_004")]
    factory = scene.objects["wall_tripple_half_01.004"]
    far, near = 0, 0
    for face in city.data.polygons:
        if city.material_slots[face.material_index].name != "Yard_Windows":
            continue
        p, inside = face.center, -face.normal
        if p.y > 100.:
            depths = [_ray(b, p, inside)[1] for b in buildings]
            assert sum(abs(d - .105) < .001 for d in depths) == 1, (p, depths)
            far += 1
        else:
            # The projecting bay has a steel back and bears on the side wall.
            backing, d = _ray(city, p + inside * .001, inside)
            assert backing == "Yard_RoofZinc" and d < .01, (p, backing, d)
            _, wall = _ray(factory, p + inside * .12, Vector((1., 0., 0.)))
            assert .09 < wall < .46, (p, wall)
            # Only the right-hand oriel is forced to the dim curtain tile.
            uv = city.data.uv_layers.active.uv
            assert all(2 / 3 < uv[i].vector.x < 1. for i in face.loop_indices)
            near += 1
    assert (far, near) == (22, 4), (far, near)
    print(f"Anchored panes on existing facades={far} and factory bay={near}")


def _surfaces(obj):
    assert not obj.data.validate() and obj.matrix_world.is_identity, obj.name
    for name, part in alley.section(obj.data, obj.matrix_world, obj.material_slots):
        assert name.startswith("Yard_")
        info = alley.material_info(bpy.data.materials[name])
        if name in {"Yard_Lamplight", "Yard_Windows"}:
            assert info["strength"] > 0. and "emission" in info["images"], name
        else:
            assert info["strength"] == 0., name
        if name in {"Yard_Limewash", "Yard_Limestone", "Yard_Oak"}:
            assert {"color", "roughness", "normal"} <= info["images"].keys(), name
        if name == "Yard_Details":
            assert {"color", "roughness", "metallic"} <= info["images"].keys(), name
        for image in info["images"].values():
            path = Path(image)
            assert path.is_absolute() and path.is_file() and path.parent == YARD, image
        pos, normals, uv, tri, lightmap = alley.weld([part], True)
        a, b, c = np.moveaxis(pos[tri], 1, 0)
        normal = np.cross(b - a, c - a)
        assert ((normals[tri].mean(axis=1) * normal).sum(axis=1) > 0.).all(), name
        for channel in (uv, lightmap):
            a, b, c = np.moveaxis(channel[tri], 1, 0)
            u, v = b - a, c - a
            assert (abs(u[:, 0] * v[:, 1] - u[:, 1] * v[:, 0]) > 1e-14).all(), name
        assert 0. <= lightmap.min() and lightmap.max() <= 1., name
        yield name, len(tri)


def check():
    scene = bpy.context.scene
    original = {obj: obj.hide_render for obj in scene.objects}
    yard = build_courtyard()
    assert set(scene.objects).difference(original) == set(yard.all_objects)
    assert all(not obj.parent and not obj.hide_render and obj.visible_get() for obj in yard.all_objects)
    hidden = {obj.name for obj, old in original.items() if old != obj.hide_render}
    assert hidden == {"wall_tripple_standard_01.001", "street_lamp_02.001", "street_lamp_02.002"}
    gate, city = yard.objects["Yard | gate"], yard.objects["Yard | north roofs"]
    lamp, = (obj for obj in yard.all_objects if obj.type == "LIGHT")
    assert lamp["falx_key"] == "yard_threshold" and lamp.data.type == "SPOT"
    intensity = lamp.data.energy / (4 * pi)
    assert abs(intensity - .64) < 1e-5 and lamp["range"] == 2.25
    print(f"yard_threshold {lamp.data.energy:.4f} W, Falx intensity={intensity:.2f}")
    _aperture(scene, gate)
    _steps(gate)
    _panes(scene, city)
    batches = dict(_surfaces(gate))
    batches.update(_surfaces(city))
    assert len(batches) == 7, batches
    graph = bpy.context.evaluated_depsgraph_get()
    removed = sum(len(scene.objects[k].evaluated_get(graph).data.loop_triangles) for k in hidden)
    print(f"{len(batches)} batches, {sum(batches.values())} added / {removed} hidden triangles", batches)


if __name__ == "__main__":
    check()

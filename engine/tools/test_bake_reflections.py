"""Blender regression for FLXRCP01/02 orientation, switching and restoration."""
from pathlib import Path
import struct
import sys

import bpy
import numpy as np

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parent))
from bake_reflections import bake_reflections


def run():
    root = Path(sys.argv[sys.argv.index("--") + 1]).resolve()
    root.mkdir(parents=True, exist_ok=True)
    path = root / "test.hdr.reflections.bin"
    bpy.ops.wm.read_factory_settings(use_empty=True)
    scene = bpy.context.scene
    scene.world = bpy.data.worlds.new("Black")
    if scene.world.node_tree is None:
        scene.world.use_nodes = True
    scene.world.node_tree.nodes["Background"].inputs["Strength"].default_value = 0
    axes = [(2, 0, 0), (0, -2, 0), (-2, 0, 0), (0, 2, 0), (0, 0, 2), (0, 0, -2)]
    colors = [(2, 0, 0), (0, 3, 0), (0, 0, 4), (2, 3, 0), (2, 0, 4), (0, 3, 4)]
    cubes = []
    for axis, color in zip(axes, colors):
        bpy.ops.mesh.primitive_cube_add(size=1, location=axis)
        cube = bpy.context.object
        mat = bpy.data.materials.new("Emitter")
        if mat.node_tree is None:
            mat.use_nodes = True
        nodes = mat.node_tree.nodes
        emitter = nodes.new("ShaderNodeEmission")
        emitter.inputs["Color"].default_value = (*color, 1.)
        mat.node_tree.links.new(emitter.outputs[0], nodes["Material Output"].inputs["Surface"])
        cube.data.materials.append(mat)
        cubes.append(cube)
    bpy.ops.object.light_add(type="POINT", location=(0, 0, 0))
    light = bpy.context.object
    light.visible_camera = True
    initial = (scene.camera, scene.render.engine, scene.cycles.samples, scene.render.filepath,
               scene.render.resolution_x, scene.render.image_settings.color_depth, set(scene.objects))
    probe = [0, 0, 0, -2, -3, -4, 5, 6, 7, .25, 1.5, .5]
    bake_reflections(path, probes=[probe, probe], width=128, size=64, samples=4,
                     exclude=[cubes[-1].name], device="CPU")
    assert (scene.camera, scene.render.engine, scene.cycles.samples, scene.render.filepath,
            scene.render.resolution_x, scene.render.image_settings.color_depth, set(scene.objects)) == initial
    assert light.visible_camera and not cubes[-1].hide_render
    data = path.read_bytes()
    assert struct.unpack_from("<8sIII", data) == (b"FLXRCP01", 2, 64, 128)
    np.testing.assert_allclose(struct.unpack_from("<12f", data, 20),
                               [0, 0, 0, 1.5, -2, -4, -6, .25, 5, 7, 3, .5])
    rgb = np.frombuffer(data, "<f2", offset=20 + 2 * 48).reshape(2, 64, 128, 3)
    for image in rgb:
        actual = image[[32, 32, 32, 32, 1, 62], [64, 96, 0, 32, 64, 64]]
        np.testing.assert_allclose(actual, colors[:-1] + [(0, 0, 0)], atol=.05)
    for values in [[], [probe] * 9, [[0] * 12], [[float("nan")] * 12]]:
        try:
            bake_reflections(path, probes=values)
        except ValueError:
            assert data == path.read_bytes()
        else:
            raise AssertionError("Invalid probes were accepted")
    # Only radiance from the visible floor remains in the capture.
    # Switching its mixed lamp off returns to the untouched black World.
    bpy.ops.mesh.primitive_plane_add(size=10, location=(0, 0, -1))
    light.data.energy = 100
    scene.render.use_persistent_data = True
    bake_reflections(path, probes=[probe], width=64, size=32, samples=8,
                     exclude=[o.name for o in cubes], switch_lights=[light.name], device="CPU")
    data = path.read_bytes()
    assert data[:8] == b"FLXRCP02"
    radiance = np.frombuffer(data, "<f2", offset=20 + 48).reshape(2, 32, 64, 3)
    assert np.mean(radiance[0, -3:]) > .1
    np.testing.assert_allclose(radiance[1], 0, atol=.001)
    assert not light.hide_render and light.visible_camera
    print("PASS FLXRCP01/02 HDR orientation, switching, multi-probe data, exclusions, cleanup and validation")


if __name__ == "__main__":
    run()

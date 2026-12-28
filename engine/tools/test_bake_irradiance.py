"""Cycles integration check. Run in a fresh, background Blender session.

blender -b --factory-startup --disable-autoexec --python-exit-code 1 \
    --python engine/tools/test_bake_irradiance.py -- build/verification/probes
"""
import struct
import sys
from pathlib import Path

import bpy
import numpy as np

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parent))
from bake_irradiance import _visibility, bake_volume


def run():
    root = Path(sys.argv[sys.argv.index("--") + 1]).resolve()
    root.mkdir(parents=True, exist_ok=True)
    path = root / "test.hdr.irradiance.bin"
    bpy.ops.wm.read_factory_settings(use_empty=True)
    scene = bpy.context.scene
    scene.world = bpy.data.worlds.new("Sky")
    if scene.world.node_tree is None:
        scene.world.use_nodes = True
    sky = scene.world.node_tree.nodes.get("Background").inputs["Color"]
    sky.default_value = (1, 1, 1, 1)
    initial = scene.render.engine, scene.cycles.samples

    def capture(**kwargs):
        before = set(scene.objects)
        bake_volume(path, bounds_min=(0, 0, 0), bounds_max=(1, 2, 3),
                    spacing=(1, 2, 3), samples=64, **kwargs)
        assert before == set(scene.objects)
        assert initial == (scene.render.engine, scene.cycles.samples)
        data = path.read_bytes()
        signature, *fields = struct.unpack_from("<8s12f", data)
        assert signature == b"FLXIRR01"
        # Blender +Z maps to Falx +Y and Blender +Y maps to Falx -Z.
        np.testing.assert_allclose(fields, [0, 0, -2, 1, 1, 3, 2, .75, 2, 2, 2, .12])
        return np.frombuffer(data, "<f4", offset=56).reshape(8, 6, 4)

    white = capture()
    np.testing.assert_allclose(white[:, :, :3], 1, atol=.1)
    assert np.min(white[:, :, 3]) > 1
    before = path.read_bytes()
    for kwargs in [dict(spacing=float("inf")), dict(spacing=.0001), dict(mixed_lights=["missing"]),
                   dict(switch_lights=["missing"])]:
        try:
            bake_volume(path, bounds_min=(0, 0, 0), bounds_max=(1, 2, 3), **kwargs)
        except ValueError:
            pass
        else:
            raise AssertionError(f"expected rejection for {kwargs}")
        assert path.read_bytes() == before
    sky.default_value = (0, 0, 0, 1)
    bpy.ops.object.light_add(type="POINT", location=(0, 0, 2))
    light = bpy.context.object
    light.data.energy = 200
    mixed = capture()
    np.testing.assert_allclose(mixed[:, :, :3], 0, atol=.001)
    assert not light.hide_render
    static = capture(mixed_lights=())
    assert static[4, 2, 0] > .1 and static[4, 3, 0] < .001, static[4]
    bpy.ops.mesh.primitive_plane_add(size=10, location=(0, 0, -.3))
    floor = bpy.context.object
    bounce = capture()
    np.testing.assert_allclose(bounce[4, 3, 3], .1, atol=.001)
    assert bounce[4, 3, 0] > .01, bounce[4]
    bake_volume(path, bounds_min=(0, 0, 0), bounds_max=(1, 2, 3),
                spacing=(1, 2, 3), samples=64, switch_lights=[light.name])
    dual = path.read_bytes()
    assert dual[:8] == b"FLXIRR02" and not light.hide_render
    states = np.frombuffer(dual, "<f4", offset=56).reshape(2, 8, 6, 4)
    np.testing.assert_allclose(states[0], bounce, atol=.001)
    np.testing.assert_allclose(states[1, :, :, :3], 0, atol=.001)
    np.testing.assert_array_equal(states[0, :, :, 3], states[1, :, :, 3])
    excluded = capture(exclude=[floor.name])
    np.testing.assert_allclose(excluded, mixed, atol=.001)
    assert bpy.context.object == floor and not floor.hide_render
    # Red is a switchable mixed light. The green sky and blue static lamp
    # stay present in both states, including on surfaces facing away from
    # the red bounce. The upward lobe must never include direct red light.
    light.data.color = (1, 0, 0)
    sky.default_value = (0, .25, 0, 1)
    bpy.ops.object.light_add(type="POINT", location=(.3, 0, 2))
    fixed = bpy.context.object
    fixed.data.color = (0, 0, 1)
    fixed.data.energy = 200
    bake_volume(path, bounds_min=(0, 0, 0), bounds_max=(1, 2, 3), spacing=(1, 2, 3),
                samples=128, mixed_lights=[light.name], switch_lights=[light.name])
    states = np.frombuffer(path.read_bytes(), "<f4", offset=56).reshape(2, 8, 6, 4)
    assert states[0, 4, 3, 0] > .01
    np.testing.assert_allclose(states[:, 4, 2, 0], 0, atol=.001)
    np.testing.assert_allclose(states[1, :, :, 0], 0, atol=.001)
    np.testing.assert_allclose(states[:, 4, 2, 1], .25, atol=.05)
    assert np.min(states[:, 4, 2, 2]) > .1
    assert not fixed.hide_render and not light.hide_render
    # Transparent bulb and opaque cage on a single mesh. The first ray
    # must pass through the bulb while the second still hits the metal.
    floor.hide_render = True
    clear = bpy.data.materials.new("Clear bulb")
    if clear.node_tree is None:
        clear.use_nodes = True
    tree = clear.node_tree
    transparent = tree.nodes.new("ShaderNodeBsdfTransparent")
    tree.links.new(transparent.outputs[0], tree.nodes["Material Output"].inputs["Surface"])
    mesh = bpy.data.meshes.new("Fixture")
    mesh.from_pydata([(x+dx, y, -.3) for x in (0, 1)
                      for dx, y in ((-.4, -.4), (.4, -.4), (.4, .4), (-.4, .4))],
                     [], [(0, 1, 2, 3), (4, 5, 6, 7)])
    mesh.materials.append(clear)
    mesh.materials.append(bpy.data.materials.new("Cage"))
    mesh.polygons[1].material_index = 1
    scene.collection.objects.link(bpy.data.objects.new("Fixture", mesh))
    bpy.context.view_layer.update()
    rays = _visibility(np.array([[0., 0., 0.], [1., 0., 0.]]), np.array([1., 3., 2.]))
    np.testing.assert_allclose(rays[:, 3], [2., .1], atol=.001)
    print("PASS FLXIRR01/02 normalization, axes, switching, mixed direct, bounce, visibility and cleanup")


if __name__ == "__main__":
    run()

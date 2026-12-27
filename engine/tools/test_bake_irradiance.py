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
from bake_irradiance import bake_volume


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
    for kwargs in [dict(spacing=float("inf")), dict(spacing=.0001), dict(mixed_lights=["missing"])]:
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
    excluded = capture(exclude=[floor.name])
    np.testing.assert_allclose(excluded, mixed, atol=.001)
    assert bpy.context.object == floor and not floor.hide_render
    print("PASS FLXIRR01 linear normalization, axes, mixed direct, bounce, visibility and cleanup")


if __name__ == "__main__":
    run()

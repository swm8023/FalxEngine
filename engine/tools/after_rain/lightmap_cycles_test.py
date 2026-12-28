"""Run in background Blender with --factory-startup --disable-autoexec on CPU."""
import json
from pathlib import Path
import sys
import tempfile
from unittest.mock import patch

import bpy
import numpy as np

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parent))
from common import WORK
import alley_stage
from lightmap_cycles import bake, mixed_emission


def test_visible_emission():
    # A mixed fixture must be visible to the panorama without changing bounce
    # energy in either switch state. Exercise both linked and constant power.
    for linked in (False, True):
        material = bpy.data.materials.new("Test fixture")
        tree = material.node_tree
        strength = tree.nodes["Principled BSDF"].inputs["Emission Strength"]
        strength.default_value = 3.5
        if linked:
            value = tree.nodes.new("ShaderNodeValue")
            tree.links.new(value.outputs[0], strength)
        mixed_emission(tree, reflection_capture=True)
        mask = strength.links[0].from_node
        assert mask.operation == "MULTIPLY"
        assert mask.inputs[0].links[0].from_socket.name == "Is Camera Ray"
        if linked:
            assert mask.inputs[1].links[0].from_node == value
        else:
            assert mask.inputs[1].default_value == 3.5
        mixed_emission(tree, reflection_capture=False)
        assert not strength.is_linked and strength.default_value == 0.
        bpy.data.materials.remove(material)


def test(root):
    bpy.ops.wm.read_factory_settings(use_empty=True)
    test_visible_emission()
    scene = bpy.context.scene
    scene.world = bpy.data.worlds.new("Sky")
    sky = np.array([.43, .56, .78])
    scene.world.node_tree.nodes["Background"].inputs["Color"].default_value = (*sky, 1.)
    bpy.ops.object.light_add(type="POINT", location=(-.5, 0., 1.))
    lamp = bpy.context.object
    lamp.name = "shop_task"
    lamp["falx_key"] = lamp.name
    lamp.data.energy = 200.
    bpy.ops.object.light_add(type="SPOT", location=(.5, 0., 1.))
    proxy = bpy.context.object
    proxy.name = "doorway_bounce"
    proxy["falx_key"] = proxy.name
    proxy["falx_realtime_only"] = True
    proxy.data.energy = 800.
    proxy.data.use_shadow = True
    # Opaque cards cover the left and right halves at 25 mm height. The
    # first is a movable that must be absent from all three passes.
    for x, name in ((-.5, "Door"), (.5, "Static")):
        bpy.ops.mesh.primitive_cube_add(size=1., location=(x, 0., .03))
        obj = bpy.context.object
        obj.name = name
        obj.scale = (.84, 2., .01)
        mat = bpy.data.materials.new(name)
        mat.node_tree.nodes["Principled BSDF"].inputs["Base Color"].default_value = (0., 0., 0., 1.)
        obj.data.materials.append(mat)
    scene.objects["Door"]["falx_key"] = "shop_door"
    records = [dict(name="shop_door", dynamic={"position": [1., 0., 0.]})]
    inputs = root / "input"
    inputs.mkdir()
    with patch.object(alley_stage, "WORK", inputs):
        lights = alley_stage.lights_and_bake(scene)
    rig = json.loads((inputs / "lights.json").read_text())
    assert rig["mixed_lights"] == [lamp.name]
    assert set(rig["exclude"]) == {"Door", proxy.name}
    assert next(r for r in lights if r["name"] == proxy.name)["light"]["cast_shadow"]
    (inputs / "export.json").write_text(json.dumps(dict(meshes=records, lights=lights)))
    (root / "job.json").write_text(json.dumps(dict(device="CPU", size=48, samples=32, dual_state=True,
                                                  sky_samples=96, contact_samples=8)))
    # Deliberately flip V. A blocker on +X should cover the right half.
    vertices = np.array([[-1, -1, 0], [1, -1, 0], [1, 1, 0], [-1, 1, 0]], np.float32)
    indices = np.array([[0, 1, 2], [0, 2, 3]], np.int32)
    uv = vertices[indices.ravel(), :2] * [.5, -.5] + .5
    np.savez(root / "receivers.npz", positions=vertices, normals=np.tile([0, 0, 1], (4, 1)).astype(np.float32),
             faces=indices, uv=uv.astype(np.float32))
    bake(root)
    with np.load(root / "passes.npz") as maps:
        left, right = np.s_[12:36, 7:17], np.s_[12:36, 31:41]
        assert maps["valid"].all()
        direct = maps["sky"].astype(float)
        np.testing.assert_allclose(direct[left].mean((0, 1)), sky, atol=.035)
        assert direct[right].mean() < .01
        visible = maps["contact"].astype(float)
        # Rays at grazing angles stop before the 25 mm high card. Under
        # cosine weighting, the surviving fraction is (height/radius)^2.
        expected = ((.025 - .00032) / .12) ** 2
        assert visible[left].mean() > .97
        np.testing.assert_allclose(visible[right].mean(), expected, atol=.012)
        assert maps["bounce"][left].mean() < .02
        print("PASS E/pi normalization, mixed direct removal, excluded door, black contact and orientation.")

    # In a dark room the mixed light can reach the receiver only via a
    # diffuse red ceiling. Surround the light with an emissive fixture so
    # the test catches both a blocked lamp and a burned-in lamp core.
    scene.world.node_tree.nodes["Background"].inputs["Strength"].default_value = 0.
    lamp.location = (0., 0., .5)
    lamp.data.energy = 20.
    lamp.hide_render = False
    ceiling = scene.objects["Static"]
    ceiling.location = (0., 0., 1.005)
    ceiling.scale = (4., 4., .01)
    tree = ceiling.active_material.node_tree
    diffuse = tree.nodes.new("ShaderNodeBsdfDiffuse")
    diffuse.inputs["Color"].default_value = (.7, 0., 0., 1.)
    tree.links.new(diffuse.outputs[0], tree.get_output_node("CYCLES").inputs["Surface"])
    bpy.ops.mesh.primitive_cube_add(size=.2, location=lamp.location)
    bulb = bpy.data.materials.new("Shop_LanternCore")
    shader = bulb.node_tree.nodes["Principled BSDF"]
    shader.inputs["Emission Color"].default_value = (1., .6, .1, 1.)
    shader.inputs["Emission Strength"].default_value = 50.
    bpy.context.object.data.materials.append(bulb)
    bpy.context.view_layer.update()
    bake(root)
    with np.load(root / "passes.npz") as maps:
        bounce = maps["bounce"].astype(float).mean((0, 1))
        assert bounce[0] > .02 and max(bounce[1:]) < .0001, bounce
        assert not maps["bounce_off"].any()
        assert not maps["sky"].any()
        assert maps["contact"].min() > .99
        print("PASS red indirect bounce, dark sky and transparent mixed fixture.", bounce)


if __name__ == "__main__":
    folder = WORK.parent / "lightmap"
    folder.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=folder) as tmp:
        test(Path(tmp))

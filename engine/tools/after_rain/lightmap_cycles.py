"""Cycles backend for lightmap.py. Run only on the private export snapshot."""
from contextlib import ExitStack
import json
from pathlib import Path
import sys
import time

import numpy as np

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parent))
from common import STREET, TOOLS, WORK


def switch_lights(rig) -> list[str]:
    """Mixed sources on the director's L circuit, in lights.json order."""
    return [name for name in rig["mixed_lights"] if name.startswith("shop_")]


def mixed_emission(tree, *, reflection_capture):
    """Show a fixture in the panorama without lighting the scene twice."""
    for node in list(tree.nodes):
        if node.type != "BSDF_PRINCIPLED":
            continue
        strength = node.inputs["Emission Strength"]
        if not reflection_capture:
            for link in list(strength.links):
                tree.links.remove(link)
            strength.default_value = 0.
            continue
        # Restrict emission to primary rays, including through a transparent
        # surface. The mixed light already accounts for direct and bounce energy.
        path = tree.nodes.new("ShaderNodeLightPath")
        mask = tree.nodes.new("ShaderNodeMath")
        mask.operation = "MULTIPLY"
        tree.links.new(path.outputs["Is Camera Ray"], mask.inputs[0])
        if strength.is_linked:
            tree.links.new(strength.links[0].from_socket, mask.inputs[1])
        else:
            mask.inputs[1].default_value = strength.default_value
        tree.links.new(mask.outputs[0], strength)


def configure_static_scene(scene, rig, export, *, reflection_capture=False):
    """Prepare a disposable Blender session for lightmap or probe baking.

    Pass the decoded lights.json and export.json. The scene's world,
    device, sampling settings and mixed light intensities are preserved.
    """
    import bpy
    # The GLB has the evaluated positions. A second, render-time displacement
    # would put parts of the road and brick receivers inside their own walls.
    for material in bpy.data.materials:
        if not material.node_tree:
            continue
        material.displacement_method = "BUMP"
        if material.name in {"security_light_bulb", "security_light_glass",
                             "Shop_LanternCore", "Shop_LanternGlass"}:
            # The bulb surrounds security_light. Like the runtime's
            # cast_shadow=false on those slots, let rays exit the fixture
            # without making the iron guard on the same mesh transparent.
            tree = material.node_tree
            tree.nodes.clear()
            window = tree.nodes.new("ShaderNodeBsdfTransparent")
            output = tree.nodes.new("ShaderNodeOutputMaterial")
            tree.links.new(window.outputs[0], output.inputs["Surface"])
        elif material.name == "Yard_Lamplight":
            # The threshold already has a real-time light.
            mixed_emission(material.node_tree, reflection_capture=reflection_capture)

    excluded, mixed = set(rig["exclude"]), set(rig["mixed_lights"])
    if excluded - set(scene.objects.keys()) or mixed & excluded:
        raise ValueError("Stale exclusion list")
    for obj in scene.objects:
        if (obj.name in excluded or not obj.visible_get()
                or obj.users_collection[0].name in {"Sky", "Light Blockers", "tree_small_02.001"}):
            obj.hide_render = True
    # The same light must not be counted in both the static and runtime pass.
    lamps = {obj.name for obj in scene.objects if obj.type == "LIGHT" and not obj.hide_render}
    live = {item["name"] for item in export["lights"] if item["name"] not in excluded}
    if lamps != mixed or live != mixed or not mixed:
        raise ValueError(f"Lights do not match the export: {lamps ^ mixed}, {live ^ mixed}")
    movable = {m["name"] for m in export["meshes"] if m["dynamic"]}
    if movable - {scene.objects[name].get("falx_key") for name in excluded}:
        raise ValueError("A movable object is still a static blocker")
    print(f"{len(mixed)} mixed, {len(excluded)} excluded.", flush=True)
    return [scene.objects[name] for name in sorted(mixed)]


def configure(scene, root, device, stack):
    import bpy
    sys.path.insert(1, str(TOOLS))
    from bake_irradiance import _configure_device

    inputs = root / "input"
    rig = json.loads((inputs / "lights.json").read_text(encoding="utf8"))
    export = json.loads((inputs / "export.json").read_text(encoding="utf8"))
    for image in bpy.data.images:
        if image.source != "FILE" or not image.filepath:
            continue
        path = Path(bpy.path.abspath(image.filepath))
        relative = STREET.name if path == STREET else path.relative_to(WORK.parent)
        frozen = inputs / relative
        if not frozen.is_file():
            raise FileNotFoundError(frozen)
        image.filepath = str(frozen)

    scene.render.engine = "CYCLES"
    scene.render.use_simplify = True
    scene.render.use_persistent_data = True
    scene.cycles.texture_limit_render = "512"
    scene.cycles.use_denoising = False
    scene.cycles.use_adaptive_sampling = False
    scene.cycles.use_light_tree = True
    scene.cycles.max_bounces = 7
    scene.cycles.diffuse_bounces = 4
    scene.cycles.glossy_bounces = 2
    scene.cycles.transmission_bounces = 4
    scene.cycles.caustics_reflective = False
    scene.cycles.caustics_refractive = False
    _configure_device(stack, scene, device)
    return configure_static_scene(scene, rig, export)


def receiver(scene, path, size):
    """A white, ray-invisible copy preserves the authored materials on all secondary hits."""
    import bpy

    with np.load(path) as data:
        positions, normals, faces, uv = (data[k] for k in ("positions", "normals", "faces", "uv"))
    mesh = bpy.data.meshes.new("GI receivers")
    mesh.vertices.add(len(positions))
    # Avoid a coincident ray origin while keeping sub-millimetre trim contact.
    mesh.vertices.foreach_set("co", (positions + .00032 * normals).ravel())
    mesh.loops.add(faces.size)
    mesh.loops.foreach_set("vertex_index", faces.ravel())
    mesh.polygons.add(len(faces))
    mesh.polygons.foreach_set("loop_start", np.arange(0, faces.size, 3, dtype=np.int32))
    mesh.update(calc_edges=True)
    mesh.polygons.foreach_set("use_smooth", np.ones(len(faces), dtype=bool))
    mesh.normals_split_custom_set_from_vertices(normals.tolist())
    layer = mesh.uv_layers.new(name="Lightmap")
    layer.uv.foreach_set("vector", uv.ravel())

    mat = bpy.data.materials.new("White diffuse receiver")
    mesh.materials.append(mat)
    tree = mat.node_tree
    nodes = tree.nodes
    nodes.clear()
    white = nodes.new("ShaderNodeBsdfDiffuse")
    white.inputs["Color"].default_value = (1, 1, 1, 1)
    output = nodes.new("ShaderNodeOutputMaterial")
    tree.links.new(white.outputs[0], output.inputs["Surface"])
    target = nodes.new("ShaderNodeTexImage")
    image = bpy.data.images.new("E / pi", size, size, alpha=True, float_buffer=True, is_data=True)
    image.colorspace_settings.name = "Non-Color"
    target.image = image
    nodes.active = target

    bpy.ops.object.select_all(action="DESELECT")
    obj = bpy.data.objects.new("GI receiver", mesh)
    scene.collection.objects.link(obj)
    obj.visible_shadow = obj.visible_diffuse = obj.visible_glossy = False
    obj.visible_transmission = obj.visible_volume_scatter = False
    obj.select_set(True)
    bpy.context.view_layer.objects.active = obj

    def capture(mode, samples):
        scene.cycles.samples = samples
        settings = dict(type="DIFFUSE", pass_filter={mode})
        if mode == "CONTACT":
            ao = nodes.new("ShaderNodeAmbientOcclusion")
            ao.inputs["Distance"].default_value = .12
            ao.samples = 4
            emission = nodes.new("ShaderNodeEmission")
            tree.links.new(ao.outputs["AO"], emission.inputs["Color"])
            tree.links.new(emission.outputs[0], output.inputs["Surface"])
            nodes.active = target
            settings = dict(type="EMIT")
        print(f"Start {mode} {size}px x {samples} samples", flush=True)
        start = time.perf_counter()
        result = bpy.ops.object.bake(**settings, target="IMAGE_TEXTURES", use_selected_to_active=False,
                                     margin=0, use_clear=True, uv_layer=layer.name)
        if "FINISHED" not in result:
            raise RuntimeError(f"Cycles {mode} failed: {result}")
        pixels = np.empty(size * size * 4, np.float32)
        image.pixels.foreach_get(pixels)
        values = pixels.reshape(size, size, 4)[::-1]
        if not np.all(np.isfinite(values)) or values.max() > 65504:
            raise ValueError(f"Invalid radiance: {mode}")
        # Keep alpha as coverage until all three passes have been combined.
        print(f"{mode} {time.perf_counter() - start:.1f}s, max {values.max():.4g}", flush=True)
        return values
    return capture


def opaque_blockers():
    """Sky visibility and short AO rays only need opacity, not surface detail.

    Cycles resynchronizes the scene between bakes. Skip reloading full PBR
    sets for known opaque blockers. Preserve all cutouts, emitters and
    transmissive or mixed materials, including the shop's glazed panes.
    """
    import bpy

    for material in bpy.data.materials:
        tree = material.node_tree
        if not tree:
            continue
        output = tree.get_output_node("CYCLES")
        if not output or not output.inputs["Surface"].is_linked:
            continue
        node = output.inputs["Surface"].links[0].from_node
        if node.type != "BSDF_PRINCIPLED":
            continue
        slots = node.inputs
        if (slots["Alpha"].is_linked or slots["Alpha"].default_value < 1
                or slots["Transmission Weight"].is_linked or slots["Transmission Weight"].default_value
                or slots["Emission Color"].is_linked or any(slots["Emission Color"].default_value[:3])):
            continue
        tree.links.new(tree.nodes.new("ShaderNodeBsdfDiffuse").outputs[0], output.inputs["Surface"])


def bake(root):
    import bpy

    job = json.loads((root / "job.json").read_text(encoding="utf8"))
    scene = bpy.context.scene
    with ExitStack() as stack:
        mixed = configure(scene, root, job["device"], stack)
        capture = receiver(scene, root / "receivers.npz", job["size"])
        # Same units and pass split as bake_irradiance.bake_volume. Preserve
        # sky direct and all indirect light without noisy pass subtraction.
        bounce = capture("INDIRECT", job["samples"])
        indirect = dict(bounce=bounce[:, :, :3].astype(np.float16))
        valid = bounce[:, :, 3] > .5
        if job.get("dual_state"):
            rig = json.loads((root / "input/lights.json").read_text(encoding="utf8"))
            switched = switch_lights(rig)
            if not switched:
                raise ValueError("Dual lightmaps require switchable mixed lights")
            print("Lights off:", ", ".join(switched), flush=True)
            for name in switched:
                scene.objects[name].hide_render = True
            dark = capture("INDIRECT", job["samples"])
            if not np.array_equal(dark[:, :, 3] > .5, valid):
                raise ValueError("Different UV coverage between lighting states")
            indirect["bounce_off"] = dark[:, :, :3].astype(np.float16)
        for lamp in mixed:
            lamp.hide_render = True
        opaque_blockers()
        sky = capture("DIRECT", job["sky_samples"])
        contact = capture("CONTACT", job["contact_samples"])
        if not valid.any() or not all(np.array_equal(p[:, :, 3] > .5, valid) for p in (sky, contact)):
            raise ValueError("The three Cycles passes cover different texels")
        np.savez(root / "passes.npz", **indirect,
                 sky=sky[:, :, :3].astype(np.float16), contact=contact[:, :, 0].astype(np.float16),
                 valid=valid)


if __name__ == "__main__":
    bake(Path(sys.argv[sys.argv.index("--") + 1]))

"""Bake a Falx irradiance volume in Blender. Coordinates and spacings are
in raw Blender units, mapped to Falx world (x, z, -y). Output is the binary
companion to an HDR environment, e.g. street.hdr.irradiance.bin.

blender -b --disable-autoexec scene.blend --python-exit-code 1 \
    --python engine/tools/bake_irradiance.py -- street.hdr.irradiance.bin \
    --min -5 -5 -1 --max 5 5 4 --spacing .5 --samples 128 --exclude "Door"
"""
import argparse
import math
import os
import struct
import sys
import tempfile
from contextlib import ExitStack
from pathlib import Path

import bpy
import numpy as np
from mathutils import Vector
from mathutils.bvhtree import BVHTree


# Falx +X,-X,+Y,-Y,+Z,-Z expressed in Blender coordinates.
AXES = np.array([(1, 0, 0), (-1, 0, 0), (0, 0, 1), (0, 0, -1),
                 (0, -1, 0), (0, 1, 0)], dtype=np.float64)
MAX_PROBES = 262_144


def _set(stack, obj, **values):
    for name, value in values.items():
        stack.callback(setattr, obj, name, getattr(obj, name))
        setattr(obj, name, value)


def _grid(bounds_min, bounds_max, spacing):
    lo = np.asarray(bounds_min, dtype=float)
    hi = np.asarray(bounds_max, dtype=float)
    step = np.broadcast_to(np.asarray(spacing, dtype=float), (3,))
    if (lo.shape != (3,) or hi.shape != (3,) or not np.all(hi > lo)
            or not np.all(np.abs([lo, hi]) <= 1e8)
            or not np.isfinite(step).all() or not np.all(step >= 1e-4)):
        raise ValueError("Expected finite, increasing XYZ bounds and positive spacing")
    origin = np.array([lo[0], lo[2], -hi[1]])
    extent = (hi - lo)[[0, 2, 1]]
    dims = np.maximum(2, np.ceil(extent / step[[0, 2, 1]]).astype(np.int64) + 1)
    sizes = extent / (dims - 1)
    if not np.all((sizes >= 1e-4) & (sizes <= 1e6)) or math.prod(map(int, dims)) > MAX_PROBES:
        raise ValueError("Invalid spacing or grid exceeds Falx limit of 262144 probes")
    # The linear probe index is x + nx * (y + ny * z).
    lattice = np.indices(tuple(dims[::-1])).reshape(3, -1)[::-1].T
    falx = origin + lattice * sizes
    blender = falx[:, [0, 2, 1]] * (1, -1, 1)
    return origin, sizes, dims, blender


def _transparent_slot(material):
    """Only ignore an unconditionally clear, untinted, non-volumetric surface."""
    if not material or not material.node_tree:
        return False
    for node in material.node_tree.nodes:
        if node.type != "OUTPUT_MATERIAL" or not node.is_active_output:
            continue
        if node.inputs["Volume"].is_linked or not node.inputs["Surface"].is_linked:
            continue
        shader = node.inputs["Surface"].links[0].from_node
        if shader.type == "BSDF_TRANSPARENT":
            color = shader.inputs["Color"]
            return not color.is_linked and min(color.default_value[:3]) >= .999
    return False


def _visibility(centers, sizes):
    """Trace bounded, axial rays against evaluated geometry, including instances.

    The broad phase only visits probes whose neighbouring cells overlap the
    instance. Limit memory to one mesh BVH even in large environments.
    """
    graph = bpy.context.evaluated_depsgraph_get()
    distances = np.full((len(centers), 6), 2.0)
    back = np.zeros_like(distances, dtype=bool)
    reach = sizes[[0, 2, 1]] * 1.1
    for inst in graph.object_instances:
        obj = inst.object
        if (obj.type != "MESH" or not obj.data.polygons or obj.hide_render
                or not obj.visible_shadow or (inst.parent and inst.parent.hide_render)):
            continue
        matrix = inst.matrix_world.copy()
        corners = np.asarray([tuple(matrix @ Vector(p)) for p in obj.bound_box])
        near = np.flatnonzero(np.all((centers >= corners.min(axis=0) - reach)
                                     & (centers <= corners.max(axis=0) + reach), axis=1))
        if not near.size:
            continue
        inv = matrix.inverted_safe()
        # A fixture may share one mesh between a transparent bulb and an
        # opaque cage. The axial occlusion test must use the same clear
        # material slots as the Cycles transport pass.
        clear = {i for i, slot in enumerate(obj.material_slots) if _transparent_slot(slot.material)}
        if clear:
            faces = [tuple(f.vertices) for f in obj.data.polygons if f.material_index not in clear]
            if not faces:
                continue
            bvh = BVHTree.FromPolygons([v.co for v in obj.data.vertices], faces)
        else:
            bvh = BVHTree.FromObject(obj, graph)
        local = [inv @ Vector(centers[i]) for i in near]
        for axis, normal in enumerate(AXES):
            ray = inv.to_3x3() @ Vector(normal)
            scale = ray.length * sizes[axis // 2]
            if scale <= 0:
                continue
            ray.normalize()
            for i, p in zip(near, local):
                _, n, _, hit = bvh.ray_cast(p, ray, 1.1 * scale)
                if hit is not None and hit < distances[i, axis] * scale:
                    distances[i, axis] = hit / scale
                    back[i, axis] = n.dot(ray) > 0
    # A point inside a solid sees its backfaces in nearly all directions.
    # Do not discard probes beside one-sided planes or thin sheets.
    invalid = (back.sum(axis=1) >= 5) | (distances.min(axis=1) < 1e-4)
    distances[invalid] = 0
    return distances


def _receiver(stack, scene, centers, radius):
    """Place six ray-invisible, one-texel diffuse faces at each probe."""
    count = len(centers) * 6
    width = math.ceil(math.sqrt(count))
    height = math.ceil(count / width)
    image = bpy.data.images.new("Falx volume", width, height, float_buffer=True)
    stack.callback(bpy.data.images.remove, image)
    image.colorspace_settings.name = "Non-Color"
    mat = bpy.data.materials.new("Falx white receiver")
    stack.callback(bpy.data.materials.remove, mat)
    if mat.node_tree is None:
        mat.use_nodes = True
    nodes = mat.node_tree.nodes
    nodes.clear()
    bsdf = nodes.new("ShaderNodeBsdfDiffuse")
    bsdf.inputs["Color"].default_value = (1, 1, 1, 1)
    output = nodes.new("ShaderNodeOutputMaterial")
    mat.node_tree.links.new(bsdf.outputs[0], output.inputs["Surface"])
    target = nodes.new("ShaderNodeTexImage")
    target.image = image
    nodes.active = target

    # Positive winding around each cardinal normal. The triangle centroid
    # coincides with the probe and maps to the exact centre of one texel.
    tangent = np.roll(AXES, 1, axis=1)
    bitangent = np.cross(AXES, tangent)
    offsets = np.stack((tangent, bitangent, -tangent - bitangent), axis=1)
    verts = centers[:, None, None, :] + offsets * radius
    mesh = bpy.data.meshes.new("Falx probe receivers")
    stack.callback(bpy.data.meshes.remove, mesh)
    mesh.vertices.add(count * 3)
    mesh.vertices.foreach_set("co", verts.astype(np.float32).ravel())
    mesh.loops.add(count * 3)
    mesh.loops.foreach_set("vertex_index", np.arange(count * 3, dtype=np.int32))
    mesh.polygons.add(count)
    mesh.polygons.foreach_set("loop_start", np.arange(count, dtype=np.int32) * 3)
    mesh.update(calc_edges=True)
    pixel = np.arange(count)
    uv = np.column_stack((pixel % width, pixel // width))[:, None, :] + 0.5
    uv = (uv + [[.45, 0], [0, .45], [-.45, -.45]]) / [width, height]
    layer = mesh.uv_layers.new(name="ProbeUV")
    layer.data.foreach_set("uv", uv.astype(np.float32).ravel())
    mesh.materials.append(mat)
    obj = bpy.data.objects.new("Falx volume receiver", mesh)
    stack.callback(bpy.data.objects.remove, obj, do_unlink=True)
    scene.collection.objects.link(obj)
    obj.visible_shadow = obj.visible_diffuse = obj.visible_glossy = False
    obj.visible_transmission = obj.visible_volume_scatter = False
    obj.select_set(True)
    bpy.context.view_layer.objects.active = obj

    def capture(filters):
        result = bpy.ops.object.bake(type="DIFFUSE", pass_filter=set(filters),
                                     target="IMAGE_TEXTURES", use_selected_to_active=False,
                                     margin=0, use_clear=True, uv_layer=layer.name)
        if "FINISHED" not in result:
            raise RuntimeError(f"Cycles bake failed: {result}")
        rgba = np.empty(width * height * 4, dtype=np.float32)
        image.pixels.foreach_get(rgba)
        return rgba.reshape(-1, 4)[:count, :3].reshape(-1, 6, 3)

    return capture


def _configure_device(stack, scene, device):
    if device == "CPU":
        _set(stack, scene.cycles, device="CPU")
    elif device:
        prefs = bpy.context.preferences.addons["cycles"].preferences
        _set(stack, prefs, compute_device_type=device)
        devices = prefs.get_devices_for_type(device)
        if not any(d.type == device for d in devices):
            raise ValueError(f"Cycles {device} device unavailable")
        for d in devices:
            _set(stack, d, use=d.type == device)
        _set(stack, scene.cycles, device="GPU")


def _lighting_groups(scene, mixed_lights, exclude, switch_lights):
    lamps = {o.name for o in scene.objects if o.type == "LIGHT"}
    mixed = lamps if mixed_lights is None else set(mixed_lights)
    excluded = set(exclude)
    unknown = (mixed - lamps) | (excluded - set(scene.objects.keys()))
    if unknown:
        raise ValueError(f"Unknown light or excluded object: {sorted(unknown)}")
    switches = set(switch_lights)
    if switches - (mixed - excluded) or any(scene.objects[n].hide_render for n in switches):
        raise ValueError("Switchable lights must be visible, non-excluded mixed lights")
    return mixed, excluded, switches


def bake_volume(output_path, *, bounds_min, bounds_max, spacing=0.6, samples=64,
                mixed_lights=None, exclude=(), switch_lights=(), fade_cells=0.75, normal_bias=0.12,
                gain=1.0, scene=None, device=None):
    """Bake diffuse E/pi in scene-linear units with scene lights and World.

    Mixed lights contribute indirect bounce only (default: all light objects).
    Lights outside that list and emissive geometry contribute both direct and
    indirect light. Exclude dynamic objects and lights by Blender object name.
    A nonempty switch_lights group adds a second bake with just those lamps off.
    """
    scene = scene or bpy.context.scene
    if bpy.context.mode != "OBJECT" or scene != bpy.context.scene:
        raise ValueError("Activate the source scene in Object Mode before baking")
    if not (1 <= samples <= 1_000_000 and 0 <= fade_cells <= 1024
            and 0 <= normal_bias <= 1 and 0 <= gain <= 256):
        raise ValueError("Invalid samples, fade, normal bias or gain")
    origin, sizes, dims, centers = _grid(bounds_min, bounds_max, spacing)
    mixed, excluded, switches = _lighting_groups(scene, mixed_lights, exclude, switch_lights)
    print(f"Falx probes {tuple(map(int, dims))}, {samples} samples, {len(mixed)} mixed lights", flush=True)
    with ExitStack() as stack:
        _set(stack, scene.render, engine="CYCLES")
        _set(stack, scene.cycles, samples=samples, use_denoising=False, use_adaptive_sampling=False)
        _configure_device(stack, scene, device)
        for name in excluded:
            _set(stack, scene.objects[name], hide_render=True)
        active = bpy.context.view_layer.objects.active
        stack.callback(setattr, bpy.context.view_layer.objects, "active", active)
        for obj in bpy.context.selected_objects:
            obj.select_set(False)
            stack.callback(obj.select_set, True)
        distances = _visibility(centers, sizes)
        valid = np.any(distances > 0, axis=1)
        if not np.any(valid):
            raise ValueError("All probes are inside geometry")
        capture = _receiver(stack, scene, centers[valid], min(0.001, min(sizes) * 0.005))
        if mixed - excluded:
            # Separating the two passes avoids Monte Carlo subtraction noise
            # and preserves direct sky alongside all static diffuse bounces.
            states = [capture({"INDIRECT"})]
            if switches:
                print(f"Alternate irradiance, switching off {sorted(switches)}", flush=True)
                for name in switches:
                    _set(stack, scene.objects[name], hide_render=True)
                states.append(capture({"INDIRECT"}))
            for name in mixed - excluded - switches:
                _set(stack, scene.objects[name], hide_render=True)
            # Direct sky and non-mixed sources are invariant across states.
            direct = capture({"DIRECT"})
            for rgb in states:
                rgb += direct
        else:
            states = [capture({"DIRECT", "INDIRECT"})]
        if not all(np.isfinite(rgb).all() for rgb in states):
            raise ValueError("Cycles returned non-finite probe radiance")
    values = np.zeros((len(centers), 6, 4), dtype="<f4")
    values[:, :, 3] = distances
    path = Path(output_path).resolve()
    path.parent.mkdir(parents=True, exist_ok=True)
    magic = b"FLXIRR02" if switches else b"FLXIRR01"
    header = struct.pack("<8s12f", magic, *origin, gain, *sizes, fade_cells, *dims, normal_bias)
    # Publish only complete grids to the editor's asset watcher.
    with tempfile.NamedTemporaryFile(dir=path.parent, delete=False) as tmp:
        try:
            tmp.write(header)
            for rgb in states:
                values[valid, :, :3] = np.clip(rgb, 0, 65504)
                tmp.write(values.tobytes())
            tmp.close()
            os.replace(tmp.name, path)
        finally:
            tmp.close()
            Path(tmp.name).unlink(missing_ok=True)
    energy = ", ".join(f"{rgb.mean():.4f}" for rgb in states)
    print(f"Falx volume {path}: {valid.sum()}/{len(centers)} probes, mean E/pi={energy}", flush=True)
    return path


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("output_path")
    parser.add_argument("--min", dest="bounds_min", type=float, nargs=3, required=True)
    parser.add_argument("--max", dest="bounds_max", type=float, nargs=3, required=True)
    parser.add_argument("--spacing", type=float, default=.6)
    parser.add_argument("--samples", type=int, default=64)
    parser.add_argument("--device", choices=["CPU", "OPTIX", "CUDA", "HIP", "METAL", "ONEAPI"])
    parser.add_argument("--exclude", action="append", default=[])
    parser.add_argument("--switch-light", dest="switch_lights", action="append", default=[])
    light_group = parser.add_mutually_exclusive_group()
    light_group.add_argument("--mixed-light", dest="mixed_lights", action="append")
    light_group.add_argument("--all-static", dest="mixed_lights", action="store_const", const=[])
    parser.add_argument("--fade-cells", type=float, default=.75)
    parser.add_argument("--normal-bias", type=float, default=.12)
    parser.add_argument("--gain", type=float, default=1.)
    args = parser.parse_args(sys.argv[sys.argv.index("--") + 1:] if "--" in sys.argv else [])
    bake_volume(**vars(args))


if __name__ == "__main__":
    main()

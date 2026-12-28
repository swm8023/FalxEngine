"""Blender half of assemble.py. Read evaluated, visible geometry with scripts disabled."""
import json
import math
from pathlib import Path
import sys
from collections import defaultdict

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parent))

import bpy
from mathutils import Matrix, Vector

import alley_fixtures
import alley_ground
import alley_stage
import numpy as np

from common import EXPORT, MODELS, TOOLS, WORK, cache_output, cache_valid, meta, slug, xyz
from alley_check import unchanged_mesh
from alley_uv import lightmap, project, sparse_clusters

sys.path.insert(1, str(TOOLS))
from ue_office_mesh import write_mesh

FLOOR = "floor_01_Main_02"
WALL = "modular_factory_facade_brick_worldspace"
PLASTER = "modular_urban_apartments_facade"
SKIP = {"Sky", "LightBlocker_100Percent", "Fog_FG", "blocking_ao_basic", "street_rat_hair"}
DENSITY = {
    "Bark": .16,
    "grass_medium_01.001": .135, "rock_moss_set_02": .18, "weed_plant_02": .36,
}
AXES = np.array([[1, 0, 0], [0, 0, 1], [0, -1, 0]], np.float32)


def array(seq, key, width=1, dtype=np.float32):
    values = np.zeros(len(seq) * width, dtype=dtype)
    seq.foreach_get(key, values)
    return values.reshape(-1, width) if width > 1 else values


def uv_coordinates(name, uv, vertices, indices, material):
    world = name.startswith(WALL) or name in {PLASTER, "ph_brick_worldspace"} or name.startswith(PLASTER + "_building")
    if world:
        p = vertices[indices]
        face = np.cross(p[:, 1] - p[:, 0], p[:, 2] - p[:, 0])
        axis = np.abs(face).argmax(axis=1)
        size = .32 if name == "ph_brick_worldspace" else .3
        uv = project(p.reshape(-1, 3), np.repeat(axis, 3)) * size
    elif name == FLOOR:
        uv = alley_ground.planar_uv(vertices[indices.ravel(), :2])
    elif material.node_tree:
        mapping = next((n for n in material.node_tree.nodes if n.type == "MAPPING" and n.outputs[0].is_linked), None)
        if mapping:
            uv = uv * np.asarray(mapping.inputs["Scale"].default_value[:2], np.float32)
    uv[:, 1] = 1. - uv[:, 1]
    if name.startswith(("modular_factory_facade_trim_", "modular_urban_apartments_facade_trim_")):
        # Interpolated bevel UVs may differ by a float32 ULP across Blender
        # runs. Snap these 1K trims to an eighth of a texel before welding.
        uv = np.rint(uv * 8192.) / 8192.
    return uv


def section(mesh, matrix, slots):
    # Split faces, not vertices, by material. The loop normals on hard edges,
    # mirrored geometry winding and split per-corner UVs survive this conversion.
    transform = np.asarray(matrix, np.float32)
    linear = transform[:3, :3]
    if abs(np.linalg.det(linear)) < 1e-10:
        return
    points = array(mesh.vertices, "co", 3) @ linear.T + transform[:3, 3]
    corners = array(mesh.loops, "vertex_index", dtype=np.int32)
    loops = array(mesh.loop_triangles, "loops", 3, np.int32)
    if np.linalg.det(linear) < 0:
        loops = loops[:, ::-1]
    slots_idx = array(mesh.loop_triangles, "material_index", dtype=np.int32)
    layer = next((uv for uv in mesh.uv_layers if uv.active_render), mesh.uv_layers.active)
    uv = array(layer.uv, "vector", 2) if layer else np.zeros((len(corners), 2), np.float32)
    normals = array(mesh.corner_normals, "vector", 3) @ np.linalg.inv(linear)
    normals /= np.maximum(np.linalg.norm(normals, axis=1, keepdims=True), 1e-10)
    for idx in np.unique(slots_idx):
        material = slots[int(idx)].material if 0 <= idx < len(slots) else None
        if not material or material.name in SKIP:
            continue
        name = material.name
        picked = loops[slots_idx == idx]
        indices = corners[picked]
        if name in DENSITY:
            mask = sparse_clusters(indices, points, DENSITY[name])
            picked, indices = picked[mask], indices[mask]
        tri = points[indices]
        area = np.cross(tri[:, 1] - tri[:, 0], tri[:, 2] - tri[:, 0])
        valid = (area * area).sum(axis=1) > 1e-21
        if not valid.any():
            continue
        picked, indices = picked[valid].ravel(), indices[valid]
        tex = uv_coordinates(name, uv[picked], points, indices, material)
        used, remap = np.unique(indices.ravel(), return_inverse=True)
        normal = normals[picked]
        # Blender may leave a zero loop normal when a simplified twig ends
        # in two opposing faces. glTF requires unit normals on every corner.
        invalid = np.linalg.norm(normal, axis=1) < .5
        if invalid.any():
            geometric = area[valid][np.flatnonzero(invalid) // 3]
            normal[invalid] = geometric / np.linalg.norm(geometric, axis=1, keepdims=True)
        yield name, (points[used], remap.astype(np.int32).reshape(-1, 3), normal, tex)


def weld(parts, static):
    offset = np.cumsum([0] + [len(p[0]) for p in parts[:-1]], dtype=np.int32)
    points = np.concatenate([p[0] for p in parts])
    faces = np.concatenate([p[1] + off for p, off in zip(parts, offset)])
    corners = points[faces.ravel()]
    normals = np.concatenate([p[2] for p in parts])
    texture = np.concatenate([p[3] for p in parts])
    columns = [corners @ AXES.T, normals @ AXES.T, texture]
    if static:
        columns.append(lightmap(points, faces))
    data = np.column_stack(columns).astype("<f4")
    if not np.all(np.isfinite(data)):
        raise ValueError("Non-finite attributes")
    packed = data.view(f"V{data.strides[0]}").ravel()
    _, selected, indices = np.unique(packed, return_index=True, return_inverse=True)
    data = data[selected]
    return (data[:, :3], data[:, 3:6], data[:, 6:8], indices.reshape(-1, 3),
            data[:, 8:] if static else None)


def export_meshes(scene):
    dg = bpy.context.evaluated_depsgraph_get()
    batches = defaultdict(lambda: defaultdict(list))
    # A dynamic object and a static material may share a name, e.g. the
    # hinged shop_door and Shop_door wood used by its stationary jamb.
    reserved = {obj.get("falx_key") for obj in scene.objects if obj.get("falx_key")}
    moving = {}
    for obj in sorted(scene.objects, key=lambda o: o.name):
        if obj.type not in {"MESH", "CURVE"} or not obj.visible_get() or obj.hide_render:
            continue
        if obj.users_collection[0].name in {"Sky", "Light Blockers", "tree_small_02.001"}:
            continue
        inst = obj.evaluated_get(dg)
        mesh = inst.to_mesh() if inst.type == "CURVE" else inst.data
        if not mesh or not mesh.polygons:
            continue
        if obj.name == "Floor_main":
            # Keep author-painted wetness and erosion independently of the
            # optimized mesh so puddles can be meshed from the same terrain.
            np.savez(WORK / "ground.npz",
                     position=array(mesh.vertices, "co", 3) @ np.asarray(inst.matrix_world.to_3x3()).T
                     + np.asarray(inst.matrix_world.translation),
                     index=array(mesh.loop_triangles, "vertices", 3, np.int32),
                     loops=array(mesh.loop_triangles, "loops", 3, np.int32),
                     uv=array(mesh.uv_layers.active.uv, "vector", 2),
                     **{key: array(mesh.attributes[key].data, "color", 4)[:, 0]
                        for key in ("puddle", "eroded_asphalt")})
        key = obj.get("falx_key")
        if key:
            if key in moving:
                raise ValueError(f"Repeated dynamic object key {key}")
            moving[key] = alley_stage.transform(inst.matrix_world)
        matrix = Matrix.Identity(4) if key else inst.matrix_world
        for name, part in section(mesh, matrix, obj.material_slots):
            batch = slug(name)
            if batch in reserved:
                batch += "_static"
            batches[key or batch][name].append(part)
        if inst.type == "CURVE":
            inst.to_mesh_clear()
    records, materials = [], {}
    MODELS.mkdir(parents=True, exist_ok=True)
    total = 0
    for key in sorted(batches):
        parts = batches.pop(key)
        geometry = [weld(group, key not in moving) for group in parts.values()]
        count = sum(len(g[3]) for g in geometry)
        total += count
        path = MODELS / f"{key}.glb"
        # A re-export should not invalidate unchanged GLBs in the asset cook.
        staged = WORK / "current.glb"
        write_mesh(staged, geometry)
        payload = staged.read_bytes()
        if not unchanged_mesh(path, payload, len(geometry)):
            path.write_bytes(payload)
        asset = meta(path, "mesh/" + key, "model", scale=1., generate_tangents=True)
        records.append(dict(name=key, mesh=asset, materials=list(parts), triangles=count,
                            dynamic=moving.get(key)))
        for name in parts:
            if name not in materials:
                materials[name] = material_info(bpy.data.materials[name])
        print(f"{key} {count:,} triangles", flush=True)
    print(f"Converted {len(records)} batches, {total:,} triangles", flush=True)
    return records, materials


def texture_file(image):
    path = Path(bpy.path.abspath(image.filepath))
    if not path.is_file():
        raise FileNotFoundError(path)
    if path.suffix.lower() != ".exr":
        return str(path)
    # Blender is already an OpenEXR reader, avoid an external codec dependency.
    # Roughness, metallic and tangent normals are linear data, not display RGB.
    target = WORK / "linear" / (path.stem + ".npy")
    if not cache_valid(target):
        w, h = image.size
        rgba = np.empty(w * h * 4, np.float32)
        image.pixels.foreach_get(rgba)
        channels = 3 if "_nor" in path.stem.lower() else 1
        linear = rgba.reshape(h, w, 4)[::-1, :, :channels]
        with cache_output(target) as output:
            np.save(output, np.clip(linear * 255. + .5, 0., 255.).astype(np.uint8), allow_pickle=False)
        image.buffers_free()
    return str(target)


def material_info(mat):
    nodes = list(mat.node_tree.nodes) if mat.node_tree else []
    bsdf = next((n for n in nodes if n.type == "BSDF_PRINCIPLED"), None)
    info = dict(color=list(mat.diffuse_color), roughness=mat.roughness, metallic=mat.metallic,
                images={})
    if bsdf:
        info.update(color=list(bsdf.inputs["Base Color"].default_value),
                    roughness=bsdf.inputs["Roughness"].default_value,
                    metallic=bsdf.inputs["Metallic"].default_value)
    if mat.name.startswith(("Shop_", "Yard_")):
        if not bsdf:
            raise ValueError(f"Expected Principled BSDF on {mat.name}")
        info.update(alpha=bsdf.inputs["Alpha"].default_value,
                    emission=list(bsdf.inputs["Emission Color"].default_value),
                    strength=bsdf.inputs["Emission Strength"].default_value,
                    transmission=bsdf.inputs["Transmission Weight"].default_value,
                    ior=bsdf.inputs["IOR"].default_value)
        for role, label in (("color", "Base Color"), ("normal", "Normal"),
                            ("metallic", "Metallic"), ("roughness", "Roughness"),
                            ("emission", "Emission Color"), ("alpha", "Alpha")):
            slot = bsdf.inputs[label]
            if not slot.is_linked:
                continue
            node = slot.links[0].from_node
            if node.type == "NORMAL_MAP":
                info["normal_scale"] = node.inputs["Strength"].default_value
                node = node.inputs["Color"].links[0].from_node
            if node.type != "TEX_IMAGE" or not node.image:
                raise ValueError(f"Expected direct image input {mat.name}.{label}")
            info["images"][role] = texture_file(node.image)
        return info
    if mat.name == FLOOR:
        # Export the original scan at full resolution for the sub-metre grain.
        for node in nodes:
            if node.type == "TEX_IMAGE" and node.image and "_nor_gl_" in node.image.name:
                texture_file(node.image)
        return info
    for n in nodes:
        if n.type != "TEX_IMAGE" or not n.image:
            continue
        source = Path(bpy.path.abspath(n.image.filepath)).stem.lower()
        if "wall_bricks_plaster" in source or "dry_diff" in source:
            continue
        for purpose, markers in {
            "color": ("_diff", "_color"), "normal": ("_nor",),
            "roughness": ("_rough",), "metallic": ("_metal",),
            "alpha": ("_alpha",), "orm": ("_arm", "_orm"),
        }.items():
            if any(m in source for m in markers) and purpose not in info["images"]:
                info["images"][purpose] = texture_file(n.image)
                break
    return info


def optimize_geometry(obj):
    # Keep every crown and ivy cluster. Simplify their internal topology
    # instead of removing the silhouette that blocks the sky at the arch.
    # The other targets are tiny repeated parts hidden well below eye level
    # or high above the walking area.
    ratios = {
        "tree_small_02_branches.003": .30,
        "ivy": .49,
        "potted_plant_01_pebbles": .16,
        "wall_clamp_01": .32,
        "straight_pvc_pipe_01": .30,
        "pvc_connector_": .37,
        "tree_stump_02": .33,
        "modular_chainlink_": .46,
    }
    if obj.type != "MESH":
        return
    if obj.name.startswith("potted_plant_"):
        for mod in obj.modifiers:
            if mod.type == "SUBSURF":
                mod.show_render = mod.show_viewport = False
    for prefix, ratio in ratios.items():
        if obj.name.startswith(prefix):
            mod = obj.modifiers.new("Street | reduced topology", "DECIMATE")
            mod.ratio = ratio
            break


def prepare(scene):
    # One image in the official file has a stale path outside the archive.
    # Resolve references only against the verified texture directory.
    for image in bpy.data.images:
        if image.source != "FILE" or not image.filepath:
            continue
        local = WORK / "textures" / Path(bpy.path.abspath(image.filepath)).name
        if not local.is_file():
            raise FileNotFoundError(local)
        image.filepath = str(local)
    for obj in scene.objects:
        if obj.name in {"water_manhole_cover_frame.001", "water_manhole_cover.002"}:
            obj.location.z += .012
        if obj.type == "LIGHT" or obj.name.startswith("light_blocker") or obj.name in {"Sky", "Fog_FG", "exterior_aircon_unit_rusted.001"}:
            obj.hide_render = obj.hide_viewport = True
        optimize_geometry(obj)
    scene.unit_settings.scale_length = 1.
    bpy.context.view_layer.update()


def main():
    scene = bpy.context.scene
    prepare(scene)
    alley_fixtures.open_forecourt(scene)
    flags = sys.argv[sys.argv.index("--") + 1:] if "--" in sys.argv else []
    courtyard = "--courtyard" in flags
    shop = "--shop" in flags
    alley_ground.reshape(scene)
    alley_ground.bake_asphalt(scene)
    if courtyard:
        from courtyard import build_courtyard
        build_courtyard()
    if shop:
        alley_ground.clear_threshold(scene)
        alley_stage.place_shop(scene)
    alley_fixtures.fixtures(scene, shop)
    alley_stage.rig(scene, courtyard, shop)
    lights = alley_stage.lights_and_bake(scene)
    meshes, materials = export_meshes(scene)
    alley_stage.save_reference(scene)
    cam = scene.camera
    eye = cam.matrix_world.translation.copy()
    front = cam.matrix_world.to_quaternion() @ Vector((0, 0, -1))
    fovy = 2 * math.atan(9 / 16 * math.tan(cam.data.angle_x / 2))
    camera = dict(eye=xyz(eye), look_at=xyz(eye + 6 * front), fov_y=fovy,
                  near=.035, far=240., is_main=True, exposure=1.)
    EXPORT.write_text(json.dumps(dict(camera=camera, meshes=meshes, materials=materials,
                                      ibl_strength=alley_stage.IBL_STRENGTH,
                                      lights=lights, shop=shop, courtyard=courtyard),
                                 indent=2, allow_nan=False), encoding="utf8")


if __name__ == "__main__":
    main()

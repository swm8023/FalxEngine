"""Prepare static props from pinned glTF sources in a clean Blender process."""

import sys
from pathlib import Path

import bpy
from mathutils import Matrix, Vector

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parent))
from shop_assets import CACHE, CC0, MODELS, fetch
from source_cache import checked


def import_tool(name):
    """Flatten the bind pose, retaining authored normals and UV0."""
    bpy.ops.object.select_all(action="DESELECT")
    fetch(name, offline=True)
    source = CC0 / name / (name + "_1k.gltf")
    existing = set(bpy.data.objects)
    bpy.ops.import_scene.gltf(filepath=str(source))
    loaded = set(bpy.data.objects) - existing
    # A rig may include hidden joint display meshes.
    parts = sorted((o for o in loaded if o.type == "MESH" and o.visible_get()), key=lambda o: o.name)
    bpy.ops.object.select_all(action="DESELECT")
    for obj in parts:
        obj.select_set(True)
    bpy.context.view_layer.objects.active = parts[0]
    bpy.ops.object.convert(target="MESH")
    if len(parts) > 1:
        bpy.ops.object.join()
    obj = bpy.context.object
    mesh = obj.data
    mesh.materials.clear()
    mesh.transform(obj.matrix_world)
    coords = [v.co for v in mesh.vertices]
    low = Vector([min(c[i] for c in coords) for i in range(3)])
    high = Vector([max(c[i] for c in coords) for i in range(3)])
    offset = (low + high) * .5
    offset.z = low.z
    mesh.transform(Matrix.Translation(-offset))
    mesh.name = "Shop_" + name
    print("Static tool", name, len(mesh.loop_triangles), [round(v, 4) for v in high - low])
    return mesh


def main():
    bpy.ops.wm.read_factory_settings(use_empty=True)
    meshes = {import_tool(name) for name in MODELS}
    bpy.data.libraries.write(str(checked(CACHE / "tools.blend")), meshes, fake_user=True, compress=True)


if __name__ == "__main__":
    main()

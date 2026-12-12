"""Bake a static soft contact approximation for the office floor and rugs.

These three horizontal surfaces have unique materials and planar UV0 charts.
Rasterize nearby LOD0 triangles at several heights, then attenuate the room
probe in the existing Lit occlusion slot. Direct light shadows stay dynamic.
"""
import json
import math
from pathlib import Path
import tomllib

import numpy as np
from PIL import Image, ImageDraw, ImageFilter


def geometry(file, uv_name="TEXCOORD_0"):
    b = file.read_bytes()
    length = int.from_bytes(b[12:16], "little")
    gltf = json.loads(b[20:20+length])
    start = 28 + length

    def read(index, width):
        a = gltf["accessors"][index]
        view = gltf["bufferViews"][a["bufferView"]]
        if width is None:
            width = {"VEC2":2,"VEC3":3,"VEC4":4}[a["type"]]
        dt = np.dtype({5121: "u1", 5123: "<u2", 5125: "<u4", 5126: "<f4"}[a["componentType"]])
        offset = start + view.get("byteOffset", 0) + a.get("byteOffset", 0)
        return np.ndarray((a["count"], width), dt, b, offset,
                          (view.get("byteStride", dt.itemsize*width), dt.itemsize))

    return [(read(p["attributes"]["POSITION"], 3), read(p["indices"], 1).reshape(-1, 3),
             read(p["attributes"][uv_name], None) if uv_name in p["attributes"] else None)
            for p in gltf["meshes"][0]["primitives"]]


def world_points(vertices, pose):
    p, angles, scale = pose
    a, b, c = map(math.cos, angles)
    x, y, z = map(math.sin, angles)
    rx = np.array([[1, 0, 0], [0, a, -x], [0, x, a]])
    ry = np.array([[b, 0, y], [0, 1, 0], [-y, 0, b]])
    rz = np.array([[c, -z, 0], [z, c, 0], [0, 0, 1]])
    return (vertices * scale) @ (rz @ ry @ rx).T + p


def planar_map(points, uv, indices):
    # Derive the affine map from the largest horizontal triangle. The two
    # halves of a rug share UVs, so use one half rather than averaging the
    # opposite UV directions to zero.
    faces = points[indices]
    a, b, c = faces.transpose(1, 0, 2)
    area = np.abs(np.cross(b-a, c-a)[:, 1])
    area[faces[:, :, 1].min(axis=1) < points[:, 1].max() - .002] = 0
    ids = indices[area.argmax()]
    basis = np.column_stack([points[ids, 0], points[ids, 2], np.ones(3)])
    return np.linalg.solve(basis, uv[ids])


def bake(raw, assets, data, material_uids, to_falx, uid):
    receivers = {}
    surfaces = []
    cache = {}
    for c in data["components"]:
        if c["hidden"] or not c["visible"] or not c["shadow"]:
            continue
        key = c["mesh"]
        if key not in cache:
            cache[key] = geometry(raw / data["meshes"][key]["file"])
        for transform in c["transforms"]:
            for points, indices, uv in cache[key]:
                world = world_points(points, to_falx(transform))
                if key.endswith((".SM_Carpet001", ".SM_Ferlanqi_Flats_Floor003")):
                    receivers[c["materials"][0]] = (world, uv, indices)
                elif world[:, 1].min() < 1.6 and world[:, 1].max() > -.12:
                    surfaces.append(world[indices])
    if not receivers or not surfaces:
        return
    triangles = np.concatenate(surfaces)
    files = {tomllib.loads(p.read_text(encoding="utf8"))["uid"]: p
             for p in (assets/"materials").glob("*.material.toml")}
    for key, (world, uv, indices) in receivers.items():
        path = files[material_uids[key]]
        text = path.read_text(encoding="utf8")
        meta = tomllib.loads(text)
        size = 1024 if "floor" in key.lower() else 512
        mat = planar_map(world, uv, indices)
        scale = np.linalg.norm(mat[0]) * size
        y = triangles[:, :, 1].mean(axis=1) - world[:, 1].max()
        illumination = np.ones((size, size), np.float32)
        lo = -.025
        for hi, blur, weight in ((.11, .035, .85), (.55, .17, .74), (1.55, .38, .62)):
            layer = triangles[(y > lo) & (y <= hi)]
            lo = hi
            polygons = (layer[:, :, ::2] @ mat[:2] + mat[2]) * size
            hit = (polygons.max(axis=1) >= 0).all(axis=1) & (polygons.min(axis=1) < size).all(axis=1)
            mask = Image.new("L", (size, size))
            draw = ImageDraw.Draw(mask)
            for triangle in polygons[hit].reshape(-1, 6).tolist():
                draw.polygon(triangle, fill=255)
            coverage = np.asarray(mask.filter(ImageFilter.GaussianBlur(blur*scale)))
            illumination *= 1 - weight * coverage.astype(np.float32)/255
        name = "contact_" + material_uids[key][:8]
        tex = assets/"textures"/(name+".png")
        ao = np.rint(255 * illumination).astype(np.uint8)
        Image.fromarray(ao).convert("RGB").save(tex)
        Path(str(tex)+".meta").write_text(
            f'uid = "{uid(name)}"\nimporter_version = 1\nkind = "texture"\n\n'
            f'[texture]\ncolor_space = "linear"\ngenerate_mips = true\nmax_size = {size}\n'
            '[texture.platforms.web]\nformat = "bc4_r_unorm"\n', encoding="utf8")
        previous = meta.get("occlusion_texture")
        line = f'occlusion_texture = "{uid(name)}"\n'
        if previous:
            text = text.replace(f'occlusion_texture = "{previous}"\n', line)
        else:
            text += line
        path.write_text(text, encoding="utf8")

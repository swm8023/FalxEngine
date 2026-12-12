"""Small generated props for the office, in metres with Y up."""

import json
import struct
from pathlib import Path

import numpy as np
from ue_import_office import fields, uid


def sheet(points, uv, local, rect, outside=None, *, wrap=False):
    """One ruled surface with normals and an independent lightmap chart."""
    positions = points.reshape(-1, 3)
    dx, dy = np.gradient(points, axis=(0, 1))
    if wrap:
        # Normals along a split UV seam must be identical at both ends.
        dy[:, 0] = dy[:, -1] = (points[:, 1] - points[:, -2]) * 0.5
    normals = np.cross(dx, dy).reshape(-1, 3)
    normals /= np.maximum(np.linalg.norm(normals, axis=1, keepdims=True), 1e-12)
    ids = np.arange(len(positions)).reshape(points.shape[:2])
    a, b, c, d = [q.ravel() for q in (ids[:-1, :-1], ids[1:, :-1], ids[:-1, 1:], ids[1:, 1:])]
    tris = np.stack([a, b, c, b, d, c], axis=1).reshape((-1, 3))
    if outside is not None and np.dot(normals.mean(0), outside) < 0:
        tris = tris[:, [0, 2, 1]]
        normals = -normals
    lm = np.asarray(rect[:2]) + np.stack(local, axis=-1).reshape(-1, 2) * rect[2:]
    return positions, normals, np.stack(uv, axis=-1).reshape(-1, 2), tris, lm


def combine(surfaces):
    offsets = np.cumsum([0] + [len(s[0]) for s in surfaces[:-1]])
    return tuple(
        np.concatenate([part + start if i == 3 else part for part, start in zip(parts, offsets)])
        for i, parts in enumerate(zip(*surfaces))
    )


def glb(assets, name, positions, normals, uv, faces, uv1=None, extra=()):
    mesh_id = uid(f"mesh/{name}")
    path = assets / "models" / (name + ".glb")
    path.parent.mkdir(parents=True, exist_ok=True)
    write_mesh(path, [(positions, normals, uv, faces, uv1), *extra])
    meta = fields({"uid": mesh_id, "importer_version": 1, "kind": "model"})
    meta += "\n[model]\nscale = 1.0\ngenerate_tangents = true\n"
    Path(str(path) + ".meta").write_text(meta, encoding="utf8")
    return mesh_id


def write_mesh(path, sections):
    """Keep every section independent so material and lightmap slots survive."""
    views, accessors, binary = [], [], bytearray()

    def add(values, kind):
        index = kind == "SCALAR"
        wide = index and np.max(values) > 65535
        data = np.ascontiguousarray(values, dtype=("<u4" if wide else "<u2") if index else "<f4")
        item = {
            "bufferView": len(views),
            "count": data.size if index else len(data),
            "type": kind,
            "componentType": (5125 if wide else 5123) if index else 5126,
        }
        if kind == "VEC3":
            item.update(min=data.min(0).tolist(), max=data.max(0).tolist())
        accessors.append(item)
        views.append({"buffer": 0, "byteLength": data.nbytes, "byteOffset": len(binary)})
        binary.extend(data.tobytes())
        binary.extend(bytes(-len(binary) % 4))
        return len(accessors) - 1

    primitives = []
    for p, n, tex, tris, lm in sections:
        if np.max(tris) >= len(p) or np.min(tris) < 0:
            raise ValueError("Invalid mesh indices")
        attributes = {"POSITION": add(p, "VEC3"), "NORMAL": add(n, "VEC3"), "TEXCOORD_0": add(tex, "VEC2")}
        if lm is not None:
            attributes["TEXCOORD_1"] = add(lm, "VEC2")
        primitives.append({"indices": add(tris, "SCALAR"), "attributes": attributes})
    header = {
        "asset": {"version": "2.0"},
        "scene": 0,
        "scenes": [{"nodes": [0]}],
        "nodes": [{"mesh": 0}],
        "meshes": [{"primitives": primitives}],
        "accessors": accessors,
        "bufferViews": views,
        "buffers": [{"byteLength": len(binary)}],
    }
    doc = json.dumps(header).encode("utf8")
    doc += b" " * (-len(doc) % 4)
    path.write_bytes(
        struct.pack("<4sIII4s", b"glTF", 2, 28 + len(doc) + len(binary), len(doc), b"JSON")
        + doc
        + struct.pack("<I4s", len(binary), b"BIN\0")
        + binary
    )

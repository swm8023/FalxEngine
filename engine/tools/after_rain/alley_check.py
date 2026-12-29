"""Validate the generated Falx project. Stage obsolete generated assets on request."""
import argparse
import json
import math
from pathlib import Path
import re
import struct
import tempfile
import tomllib

import numpy as np

from common import ASSETS, MATERIALS, MODELS, PROJECT, TEXTURES, WORK, uid

SCENE = ASSETS / "scenes/main.scene.toml"


def load(file):
    return tomllib.loads(file.read_text(encoding="utf8"))


def sections(raw, slots, file):
    """Read our exporter’s GLB layout independently of Blender."""
    magic, version, total, size, typ = struct.unpack_from("<4sIII4s", raw)
    if (magic, version, total, typ) != (b"glTF", 2, len(raw), b"JSON"):
        raise ValueError(f"Invalid GLB header: {file}")
    document = json.loads(raw[20:20 + size])
    parts = document["meshes"][0]["primitives"]
    if len(parts) != slots:
        raise ValueError(f"Wrong material count: {file}")

    def values(index):
        desc = document["accessors"][index]
        view = document["bufferViews"][desc["bufferView"]]
        width = {"VEC3": 3, "VEC2": 2, "SCALAR": 1}[desc["type"]]
        dtype = {5123: "<u2", 5125: "<u4", 5126: "<f4"}[desc["componentType"]]
        offset = 28 + size + view["byteOffset"]
        return np.frombuffer(raw, dtype, desc["count"] * width, offset).reshape(-1, width)

    for part in parts:
        channels = {k: values(index) for k, index in part["attributes"].items()}
        yield channels, values(part["indices"]).reshape(-1, 3)


def unchanged_mesh(file, candidate, slots):
    """Ignore sub-micron Blender bevel noise without rounding the generated geometry."""
    if not file.is_file() or file.stat().st_size != len(candidate):
        return False
    original = file.read_bytes()
    if original == candidate:
        return True
    # Preserve changes in the GLB layout, bounds, or section counts. Welding
    # sorts by vertex bytes, so compare indexed corners in triangle order.
    start = 28 + struct.unpack_from("<I", candidate, 12)[0]
    if original[:start] != candidate[:start]:
        return False
    tolerance = dict(POSITION=1.e-6, NORMAL=2.e-4, TEXCOORD_0=2.e-7, TEXCOORD_1=2.e-7)
    for (a, i), (b, j) in zip(sections(original, slots, file), sections(candidate, slots, file)):
        if i.max() >= len(a["POSITION"]):
            return False
        for channel in a:
            if not np.allclose(a[channel][i], b[channel][j], rtol=0., atol=tolerance[channel]):
                return False
    return True


def geometry(file, slots, moving):
    count = 0
    for channels, tri in sections(file.read_bytes(), slots, file):
        positions, normals = channels["POSITION"], channels["NORMAL"]
        uv, uv1 = channels["TEXCOORD_0"], channels.get("TEXCOORD_1")
        count += len(tri)
        if tri.max() >= len(positions) or any(len(a) != len(positions) or not np.isfinite(a).all()
                                               for a in channels.values()):
            raise ValueError(f"Invalid geometry: {file}")
        if np.max(np.abs(np.linalg.norm(normals, axis=1) - 1)) > .002:
            raise ValueError(f"Invalid unit normals: {file}")
        if moving != (uv1 is None) or uv1 is not None and (uv1.min() < -1e-5 or uv1.max() > 1.00001):
            raise ValueError(f"Invalid TEXCOORD_1: {file}")
        if file.stem == "shop_door" and np.max(abs(positions[:, 2])) > .20:
            raise ValueError("A stationary object was merged into the hinged door")
        if file.stem.startswith("puddles"):
            # Only the planar receiver must be exactly horizontal. The
            # distant films taper down onto the underlying road surface.
            if ((file.stem == "puddles" and np.any(positions[:, 1] != 0))
                    or np.any(normals[:, 1] != 1)
                    or not np.array_equal(uv, positions[:, [0, 2]]) or uv1[:, 0].max() <= 0):
                raise ValueError("Puddle plane, UV or shoreline depth is invalid")
        if file.stem == "floor_01_main_02":
            expected = (positions[:, [0, 2]] + [4.25, 14.25]) / [8.5, 22.3]
            if not np.allclose(uv, expected, atol=1e-5):
                raise ValueError("Asphalt UVs no longer match the puddle bed")
    return count


def generated_assets():
    """Only claim direct files with both the generator's stem and UUID."""
    found = {}
    for folder, suffix, role in ((MODELS, ".glb.meta", "mesh"), (TEXTURES, ".png.meta", "texture"),
                                 (MATERIALS, ".material.toml", "material")):
        if folder.resolve() != folder or not folder.is_relative_to(ASSETS):
            raise ValueError(f"Unexpected asset directory: {folder}")
        for file in sorted(folder.glob("*" + suffix)):
            stem = file.name.removesuffix(suffix)
            if file.resolve() != file or file.parent != folder:
                raise ValueError(f"Unexpected sidecar: {file}")
            asset = load(file)["uid"]
            if asset != uid(f"{role}/{stem}"):
                continue
            files = [file]
            if role != "material":
                content = file.with_suffix("")
                if content.resolve() != content or content.parent != folder or not content.is_file():
                    raise ValueError(f"Invalid source of {file}")
                files.append(content)
            if role == "mesh":
                definition = ASSETS / f"meshes/{asset}.mesh.toml"
                if definition.exists():
                    model = load(definition)
                    if model["uid"] == asset and [d["geometry"] for d in model["levels"]] == [asset]:
                        files.append(definition)
            if asset in found:
                raise ValueError(f"Duplicate UID: {file}")
            found[asset] = files
    return found


def catalog():
    """A model and its geometry share a UID but belong to separate catalogs."""
    found = {}
    models = {}
    for root in (ASSETS, PROJECT / "gameplay"):
        for file in root.rglob("*"):
            if file.suffix not in {".toml", ".meta"}:
                continue
            asset = load(file).get("uid")
            if not asset:
                continue
            if file.name.endswith(".mesh.toml"):
                if asset in models:
                    raise ValueError(f"Duplicate model UID: {models[asset]} and {file}")
                models[asset] = file
                continue
            if asset in found:
                raise ValueError(f"Duplicate asset UID: {found[asset]} and {file}")
            if file.suffix == ".meta" and not file.with_suffix("").is_file():
                raise ValueError(f"Missing source of {file}")
            found[asset] = file
    return found


def retain_other_references(used, generated):
    """Preserve imported art referenced by another scene or an authored material."""
    pattern = re.compile(r"[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}")
    owned = {path for files in generated.values() for path in files}
    for file in ASSETS.rglob("*.toml"):
        if file != SCENE and file not in owned:
            used.update(asset for asset in pattern.findall(file.read_text(encoding="utf8")) if asset in generated)
    for asset in tuple(used):
        if asset in generated and generated[asset][0].parent == MATERIALS:
            used.update(load(generated[asset][0]).get("textures", {}).values())


def retire_unused(files):
    """Preserve old outputs for inspection. Do not touch lightmaps or hand-authored assets."""
    if not files:
        return
    previous = WORK / "previous"
    previous.mkdir(parents=True, exist_ok=True)
    backup = Path(tempfile.mkdtemp(prefix="alley-", dir=previous))
    if not backup.resolve().is_relative_to(WORK.resolve()):
        raise ValueError(f"Unexpected archive path {backup}")
    for src in files:
        if src.parent not in {MATERIALS, MODELS, TEXTURES, ASSETS / "meshes"} or src.resolve() != src:
            raise ValueError(f"Unexpected asset {src}")
        dest = backup / src.relative_to(ASSETS)
        dest.parent.mkdir(exist_ok=True, parents=True)
        if not dest.resolve().is_relative_to(backup) or dest.exists():
            raise ValueError(f"Unexpected archive path {dest}")
        src.rename(dest)
    print(f"Moved {len(files)} previous generated files to {backup}", flush=True)


def probe_states(volume, reflections):
    """Check the two sidecars together, including single/dual-state payload lengths."""
    with volume.open("rb") as f:
        grid = struct.unpack("<8s12f", f.read(56))
    with reflections.open("rb") as f:
        magic, count, size, width = struct.unpack("<8sIII", f.read(20))
    states = {(b"FLXIRR01", b"FLXRCP01"): 1, (b"FLXIRR02", b"FLXRCP02"): 2}.get((grid[0], magic))
    if not states:
        raise ValueError("Unsupported or mismatched lighting probe states")
    dims = grid[9:12]
    if (not all(n.is_integer() and n > 0 for n in dims)
            or volume.stat().st_size != 56 + states * int(math.prod(dims)) * 6 * 4 * 4):
        raise ValueError(f"Incomplete irradiance volume {volume}")
    if (not 1 <= count <= 8 or not 16 <= size <= width
            or reflections.stat().st_size != 20 + count * (48 + states * 3 * width * width)):
        raise ValueError(f"Incomplete reflection probes {reflections}")
    return states


def check_receivers(assignments, pages, dual_pages):
    """Check the declared layout independently of the published index and scene."""
    for page, names in pages.items():
        texture = uid("lightmap/" + page)
        present = {name for name, binding in assignments.items() if binding["texture"] == texture}
        if present != set(names):
            raise ValueError(f"Missing or unexpected {page} receivers: {sorted(present ^ set(names))}")
        dual = page in dual_pages
        if any(assignments[name].get("dual_state", False) is not dual for name in present):
            raise ValueError(f"Expected {'dual' if dual else 'single'}-state {page} receivers")


def check_bakes(meshes, assignments):
    """Require a release scene whose bindings match the published lighting assets."""
    from common_bake import exported_inputs, probe_mode
    from irradiance import VOLUME, REFLECTIONS
    from lightmap import load_lightmaps
    from lightmap_atlas import PAGES, layout

    states = probe_states(VOLUME, REFLECTIONS)
    if (WORK / "export.json").exists():
        key = exported_inputs()
    else:
        # It is safe to clean the Blender intermediates after publication.
        key = json.loads(VOLUME.with_name(VOLUME.name + ".json").read_text(encoding="utf8"))["fingerprint"]
    mode = probe_mode(key)
    if mode != (states == 2):
        raise ValueError("Mismatched probe states")
    expected = load_lightmaps(meshes, fingerprint=key, dual_state=mode)
    if not expected or assignments != expected:
        raise ValueError("Missing or stale lightmap bindings. Rebuild the affected pages and scene.")
    # A partial index and a partially rebound scene can agree with each other.
    # Also check the independently declared layout for every applicable page.
    static = {m["name"] for m in meshes if not m["dynamic"]}
    pages = {page: layout(page, 2048, static) for page in PAGES}
    check_receivers(assignments, pages, PAGES if mode else ())
    dual = sum(bool(page.get("dual_state")) for page in expected.values())
    print(f"Verified {states} probe state(s), {len(expected)} lightmapped meshes ({dual} dual-state)")


def draw_materials(renderer):
    """The alley exporter writes one model level with an explicit material for every range."""
    asset = renderer["mesh"]
    model = load(ASSETS / f"meshes/{asset}.mesh.toml")
    level, = model["levels"]
    slots = {slot["id"] for slot in model["slots"]}
    assignments = renderer["material_overrides"]
    materials = {entry["slot"]: entry["material"] for entry in assignments if "lod" not in entry}
    if (model["uid"] != asset or level["geometry"] != asset or
            len(assignments) != len(materials) or len(slots) != len(model["slots"]) or
            set(level["ranges"]) != slots or materials.keys() != slots or
            {"materials", "lod_meshes"}.intersection(renderer)):
        raise ValueError(f"Invalid mesh or slot assignments for {asset}")
    return [materials[slot] for slot in level["ranges"]]


def check(*, deep=True, retire=False, require_baked=False):
    doc = load(SCENE)
    if (doc["format"], doc["kind"], doc["version"]) != ("falx.ecs", "scene", 2):
        raise ValueError("Expected a falx.ecs v2 scene")
    if doc["uid"] != load(PROJECT / "project.toml")["entry_scene"]:
        raise ValueError("Scene UID does not match the project")
    assets = generated_assets()
    files = catalog()
    keys = [row["id"] for row in doc["entities"]]
    if len(set(keys)) != len(keys) or doc["next_id"] <= max(keys):
        raise ValueError("Duplicate or out-of-range entity ID")
    dynamic = set()
    source = WORK / "export.json"
    if source.exists():
        dynamic = {item["mesh"] for item in json.loads(source.read_text(encoding="utf8"))["meshes"]
                   if item.get("dynamic")}
    used, total = set(), 0
    meshes, assignments = [], {}
    for row in doc["entities"]:
        components = row["components"]
        env = components.get("falx.environment", {})
        if env.get("ibl") and env["ibl"] not in files:
            raise ValueError(f"Missing environment: {env['ibl']}")
        for binding in components.get("falx.behaviors", {}).get("bindings", []):
            if binding["behavior"] not in files:
                raise ValueError(f"Missing behavior: {binding['behavior']}")
        mesh = components.get("falx.mesh_renderer")
        if not mesh:
            continue
        asset = mesh["mesh"]
        model = assets[asset][1]
        used.add(asset)
        if "falx.lightmap" in components:
            chart = components["falx.lightmap"].copy()
            # The bake index stores the payload without ECS version metadata.
            if chart.pop("version", 1) != 1 or chart["texture"] not in files:
                raise ValueError(f"Missing or invalid lightmap for {model}")
            assignments[model.stem] = chart
        if model.stem.startswith("puddles"):
            expected = [0., 1., 0., 0.] if model.stem == "puddles" else None
            reflection = components.get("falx.planar_reflection")
            plane = reflection["plane"] if reflection is not None else None
            if plane != expected or mesh["cast_shadow"]:
                raise ValueError(f"Unexpected water plane or shadow state: {model}")
        moving = asset in dynamic if dynamic else model.stem.startswith("bike_") or model.stem in {
            "shop_door", "shop_pendant_glow", "shop_task_glow", "shop_fill_glow", "shop_sill_glow"}
        meshes.append(dict(name=model.stem, dynamic=moving))
        materials = draw_materials(mesh)
        if deep:
            total += geometry(model, len(materials), moving)
        for material in materials:
            file = files[material]
            used.add(material)
            for texture in load(file).get("textures", {}).values():
                if texture not in files:
                    raise ValueError(f"Missing texture {texture} for {file}")
                used.add(texture)
    if require_baked:
        check_bakes(meshes, assignments)
    retain_other_references(used, assets)
    stale = [file for key, paths in assets.items() if key not in used for file in paths]
    if retire:
        retire_unused(stale)
    detail = f", {total:,} triangles" if deep else ""
    print(f"Verified {len(used)} referenced assets{detail}, {len(stale)} prior files", flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--retire-unused", action="store_true", help="Stage unreferenced generated assets under WORK")
    parser.add_argument("--require-baked", action="store_true", help="Also require both probe files and current lightmaps")
    args = parser.parse_args()
    check(retire=args.retire_unused, require_baked=args.require_baked)

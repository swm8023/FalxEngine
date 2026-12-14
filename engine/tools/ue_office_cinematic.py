"""Build a separate, editable College Office look study from the UE export.

Run once with --prepare to write the offline renderer's scene description.
Bake that file, then use --bake PATH to assemble textures, project and cameras.
Pillow, NumPy and Python 3.11+ are required. No external project files are changed.
"""

import argparse
import hashlib
import json
import math
import tomllib
from pathlib import Path

import numpy as np
import ue_import_office as office
import ue_office_binding as binding
import ue_office_botany as botany
import ue_office_curves as curves
import ue_office_detail as detail
import ue_office_film as film
import ue_office_hearth as hearth
import ue_office_lamp as lamp
import ue_office_occlusion as occlusion
import ue_office_pantry as pantry
import ue_scene_materials as materials
from PIL import Image

WORK = office.ROOT / "build/office-film"
BOOK = "MI_Tiengen_Book01a"
GLASS = "MI_Glass002j"
CURTAIN = "MI_CurtainSet01c"
LEAVES = {"MI_Plant_Potted01_b_05", "MI_BeckLand_TrainStationWC_PottedPlants", "MI_BeechTree_Leaf"}
FLOOR = "MI_Beckland_CraftShop01a_WoodFloor01b"
CARPETS = {"MI_Carpet001", "MI_Carpet003"}
SOFAS = {"MI_SM_SingleSofa001b", "MI_BeckLand_TailorShopSofa01a"}
DESKS = {"MI_BlackThorns_DunnOffice_Cabinet004", "MI_BlackThorns_DunnOffice_Cabinet003", "MI_CoffeeTable001"}
BAKELIGHT = office.uid("office diffuse irradiance")
HIDDEN = {"MI_CandleFire001", "MI_EV_SimpleLightBeam_Indoor09"}
LAMP = "MI_BecklandTheatre_Table001"
POTTERY = "MI_Tiengen_Plate01a"


def uv_transform(info):
    uv = materials._params(info, "vectors").get("uvtransformparms", [1.0, 1.0, 0.0, 0.0])
    if info["name"] == GLASS:
        params = materials._params(info, "scalars")
        return [params.get("repeatu", 4), params.get("repeatv", 4), 0.0, 0.0]
    return uv


def surface(info):
    """Interpret the source parent families and the masks on the featured props."""
    name = info["name"]
    cfg = {"uv_transform": uv_transform(info)}
    profile = {"properties": cfg}
    if name in DESKS | SOFAS | {
        BOOK,
        LAMP,
        POTTERY,
        FLOOR,
        "MI_CommonKitchen_Fireplace001",
        "MI_CommonKitchen_Wood001",
        "MI_CommonKitchen_Window001",
        "MI_CommonKitchen_Wood002",
        "MI_Pirate_School_Library_Wall012_01b",
        "MI_Window001",
        "MI_Furniture_Rich_Bookcase001",
        "MI_Pirate_School_PotionRoom_CabinetHZ001",
        "MI_Coffeeshop_Table",
        "MI_Tiengen_Tablesandchairs04",
        "MI_OrderClockAnnex_Cabinet001",
        "MI_Coffeeshop_LightHZ001",
        "MI_Pirate_School_Library_Shelf001_02",
        "MI_Pirate_School_PotionRoom_House001_C",
        "MI_OrderClockAnnex_BrassSouvenirsa001",
        "MI_Clocklamp005",
    }:
        cfg.update(
            clearcoat=0.33 if name in SOFAS | DESKS | {FLOOR} else 0.17,
            coat_roughness=0.31 if name == FLOOR else 0.25,
        )
    tints = {
        "MI_Pirate_School_Library_WallPaper003B": [0.66, 0.61, 0.53],
        "MI_Pirate_School_Library_WallPaper003": [0.66, 0.61, 0.53],
        "MI_SM_SingleSofa001b": [0.48, 0.48, 0.47],
        FLOOR: [0.354, 0.352, 0.331],
        CURTAIN: [0.685, 0.458, 0.421],
        "MI_BeechTree_Leaf": [0.27, 0.39, 0.19],
    }
    if name in tints:
        cfg["base_color"] = tints[name] + [1.0]
    if name in SOFAS | CARPETS:
        cfg["sheen"] = 0.12
    if name in {"MI_Toy001", "MI_Toy002"}:
        cfg.update(sheen=0.28, roughness=0.97, normal_scale=0.66, occlusion_strength=0.6)
    if name in LEAVES:
        cfg.update(translucency=0.34, double_sided=True, metallic=0.0, alpha_cutoff=0.36)
    if name == "MI_BeechTree_Leaf":
        profile["roughness_range"] = (0.61, 1.0)
    if name == CURTAIN:
        cfg.update(
            sheen=0.112,
            translucency=0.14,
            metallic=0.0,
            roughness=0.9,
            normal_scale=0.77,
            occlusion_strength=0.68,
            emissive_factor=[0.0, 0.0, 0.0],
        )
        profile["roughness_range"] = (0.43, 0.77)
    if name in DESKS:
        profile["roughness_range"] = (0.226, 0.52)
    if name in SOFAS | {
        BOOK,
        "MI_Tiengen_Tablesandchairs04",
        "MI_Telescope_01",
        "MI_Beckland_FlowerShop01a_Light01a",
        "MI_OrderClockAnnex_BrassSouvenirsa001",
        "MI_Pirate_School_PotionRoom_CabinetHZ001",
        "MI_Coffeeshop_LightHZ001",
    }:
        profile["roughness_range"] = (0.12, 0.81)
    if name == GLASS:
        profile["pane"] = True
        cfg.update(
            alpha_mode="blend",
            double_sided=True,
            metallic=0.0,
            roughness=0.415,
            normal_scale=0.756,
            base_color=[1.0, 1.0, 1.0, 1.0],
            emissive_factor=[5.53, 6.62, 8.22],
            transmission={"amount": 0.81, "ior": 1.52, "thickness": 0.007, "attenuation_distance": 0.55},
        )
    if name == "MI_Pirate_Schooi_PotionRoom_Kerosene":
        # A clear chimney needs the transmitted flame, not the opaque dirt
        # colour or the silhouette cutout of the source glass material.
        cfg.update(
            alpha_mode="blend",
            double_sided=True,
            metallic=0.0,
            roughness=0.139,
            base_color=[0.99, 0.962, 0.88, 0.42],
            base_color_texture=None,
            normal_scale=0.03,
            clearcoat=0.04,
            coat_roughness=0.105,
            emissive_factor=[0.022, 0.012, 0.009],
            transmission={"amount": 0.952, "ior": 1.52, "thickness": 0.0028, "attenuation_distance": 0.07},
        )
    if name == "MI_Divination_GlassHZ01A":
        cfg.update(
            alpha_mode="blend",
            double_sided=True,
            metallic=0.07,
            roughness=0.28,
            normal_scale=0.28,
            base_color=[1.0, 0.89, 0.74, 0.21],
            emissive_factor=[0.31, 0.16, 0.07],
        )
    if name == LAMP:
        profile["stained_glass"] = True
        cfg.update(
            emissive_factor=[2.72, 1.51, 0.54],
            normal_scale=0.76,
            roughness=0.81,
            clearcoat=0.36,
            coat_roughness=0.16,
        )
    if name in {"MI_FloorLamp01b", "MI_FloorLamp01"}:
        cfg.update(emissive_factor=[13.4, 5.6, 1.43])
    if name == "MI_BlackThoms_FloorLamp02":
        cfg.update(emissive_factor=[8.0, 3.55, 1.15])
    if name == "MI_Beckland_FlowerShop01a_Light01a":
        cfg.update(emissive_factor=[11.6, 5.9, 2.0], occlusion_strength=0.65)
    if name == "MI_Coffeeshop_Lampshade01":
        cfg.update(emissive_factor=[20.0, 9.5, 3.3], normal_scale=0.28)
    if name == "MI_Beckland_FirWood001_fire":
        cfg.update(emissive_factor=[16.13, 4.73, 0.773])
    if name == POTTERY:
        # The source has almost zero substrate roughness in the highlights.
        # Keep the gilt metallic mask independent from the clear ceramic glaze.
        profile["roughness_range"] = (0.162, 0.895)
        cfg.update(clearcoat=0.36, coat_roughness=0.126, normal_scale=0.24, roughness=1.0, metallic=0.955)
    if name == BOOK:
        cfg.update(normal_scale=0.69, roughness=0.935)
    if name == FLOOR:
        profile["roughness_range"] = (0.29, 0.825)
        cfg.update(normal_scale=0.452, roughness=0.734, clearcoat=0.54, coat_roughness=0.245)
    if name == "MI_Coffeeshop_Showbox001":
        cfg.update(normal_scale=0.76, roughness=0.83, clearcoat=0.37, coat_roughness=0.15)
    if name == "MI_Furniture_Rich_Cabinet003":
        cfg.update(normal_scale=0.55, roughness=0.94, clearcoat=0.39, coat_roughness=0.218)
    if name == "MI_BlackThorns_DunnOffice_Cabinet004":
        cfg.update(
            clearcoat=0.43,
            coat_roughness=0.205,
            roughness=0.96,
            normal_scale=0.53,
            base_color=[0.5, 0.72, 0.91, 1.0],
        )
    if name == "MI_BlackThorns_DunnOffice_Cabinet003":
        cfg.update(roughness=0.94)
    if name == "MI_SM_SingleSofa001b":
        cfg.update(roughness=0.96, normal_scale=0.53)
    if name == "MI_BeckLand_TailorShopSofa01a":
        cfg.update(roughness=0.84, normal_scale=0.65)
    if name in {"MI_TiengenPaper_Disordered", "MI_TiengenPaper", "MI_Paper", "MI_Paper01a1"}:
        cfg.update(metallic=0.0, normal_scale=0.42)
    if name == "MI_BlackThames_Ceiling001":
        cfg.update(metallic=0.49)
    if name == "MI_Plant_Potted01_b_05":
        cfg.update(occlusion_strength=0.43, translucency=0.54, base_color=[1.0, 1.0, 0.88, 1.0])
    if name == "MI_BeckLand_TrainStationWC_PottedPlants":
        cfg.update(
            occlusion_strength=0.45,
            translucency=0.64,
            normal_scale=0.55,
            roughness=0.92,
            base_color=[0.77, 1.0, 0.8, 1.0],
        )
    return profile


def dress_book(entity, section):
    # Single books share the same spine in the UE export. Pick a populated
    # atlas cell deterministically and turn backwards spines around the centre.
    vertices, _, uv = section
    if uv.max(0)[0] >= 0.34:
        return
    cells = (0, 1, 3, 4, 5, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21)
    key = (str(entity["id"]) + entity["name"]).encode()
    entity["cell"] = cells[int(hashlib.md5(key, usedforsecurity=False).hexdigest(), 16) % len(cells)]
    pos = entity["position"]
    points = occlusion.world_points(vertices, (pos, entity["rotation"], entity["scale"]))
    centre = (points.min(0) + points.max(0)) * 0.5
    spine = points[abs(uv[:, 0] - 1 / 6) < 0.027].mean(0) - points.mean(0)
    if (4 < centre[2] < 5.65 or 10 < centre[2] < 12.2) and spine[2] > 0.04:
        x, y, z = entity["rotation"]
        entity["rotation"] = [x, y + math.pi, -z]
        entity["position"] = [2 * centre[0] - pos[0], pos[1], 2 * centre[2] - pos[2]]


def placements(data, orders, used):
    scene = office.Scene()
    cam = office.camera(*office.VIEWS["angle"])
    scene.add("angle", cam["eye"], camera=cam)
    office.lighting(scene, data)
    ids = {key: materials._uid("material/" + key) for key in used}
    names = {ids[k]: v["name"] for k, v in used.items()}
    office.place(scene, data, orders, ids, {"degenerate": [], "instances": {}})
    objects = tomllib.loads("\n".join(scene.rows))["entities"]
    files = {office.uid(k): v["file"] for k, v in data["meshes"].items()}
    cached = {}
    # Seat the china and papers on the writing desk and move the parcel clear
    # of the handle. The exact same transforms go to the bake and the player.
    offsets = {"SM_Coffeeshop_Plant005": (0, 0.0132, 0), "SM_TiengenPaper_Disordered_01": (0, -0.0135, 0)}
    for item in objects:
        renderer = item.get("mesh_renderer")
        if not renderer:
            continue
        item["file"] = fn = files[renderer["mesh"]]
        item["surfaces"] = subs = [names[k] for k in renderer["materials"]]
        if set(subs) <= HIDDEN:
            item["visible"] = False
        if item["name"] in offsets:
            item["position"] = (np.array(item["position"]) + offsets[item["name"]]).tolist()
        pantry.place_on_tray(item)
        if subs == [BOOK] and item["visible"]:
            if fn not in cached:
                cached[fn] = occlusion.geometry(office.RAW / fn)[0]
            dress_book(item, cached[fn])
    return objects


def uses_binding(item):
    return "cell" in item and 3.6 < item["position"][2] < 12.3


def append_prints(scene, assets, scans):
    start = len(scene.rows)
    detail.add_prints(scene, assets, scans)
    return tomllib.loads("\n".join(scene.rows[start:]))["entities"]


def refine_props(assets, objects, scans, *, replace_shade=False):
    """Use the same model copies and the same sequence of labels for all renderers."""
    (assets / "models").mkdir(parents=True, exist_ok=True)
    stock = (scans / "kraft.png").is_file()
    labels = pantry.wrappers(assets, stock) if (scans / "teas.png").is_file() else []
    replacements = {}
    assignments = {}
    flowers = botany.Specimens(scans / "botany.png") if (scans / "botany.png").is_file() else None
    plant_materials = botany.material_set(assets) if flowers else None
    plants = {}
    packet_index = 0
    for item in objects:
        if "mesh_renderer" not in item:
            continue
        file = item["file"]
        if flowers and item["surfaces"][0] in (botany.DAISY, botany.PALM):
            if file not in plants:
                plants[file] = botany.replace(assets, item, flowers, plant_materials, curves.subdivide)
                replacements[file] = True
            assignments[item["id"]] = plants[file]
            continue
        if item["surfaces"] == ["MI_Coffeeshop_Showbox001"] and (scans / "cordial.png").is_file():
            assignments[item["id"]] = pantry.cordial(assets, assets / file)
            replacements[file] = True
            continue
        if file not in replacements:
            replacements[file] = curves.refine(
                assets, item, bool(labels), stock=stock, replace_shade=replace_shade
            )
        if item["surfaces"] == ["MI_Magnifier01"]:
            assignments[item["id"]] = [*item["mesh_renderer"]["materials"], curves.lens_material(assets)]
        if labels and item.get("surfaces") == ["MI_Coffeeshop_ShowboxHZ001"]:
            assignments[item["id"]] = labels[packet_index % len(labels)]
            packet_index += 1
    return {k for k, v in replacements.items() if v}, assignments


def describe_detail(manifest, objects, scans, work):
    """Feed Cycles the same curved models, bound volumes and curled sheets as the viewport."""
    assets = work / "geometry"
    (assets / "materials").mkdir(parents=True, exist_ok=True)
    textures = manifest["materials"]
    for mat in textures:
        if mat["name"] in detail.PAINTINGS:
            name, tint = detail.PAINTINGS[mat["name"]]
            art = scans / (name + ".png")
            if art.is_file():
                mat.update(tint=tint, uv=detail.CANVAS_UV, roughness=0.784)
                mat["textures"]["base"] = str(art.resolve())
    entries = manifest["objects"]
    scene = office.Scene()
    scene.rows = [""] * len(objects)
    pages = append_prints(scene, assets, scans)
    bindings = binding.spines(assets, scans)
    replacements, assignments = refine_props(assets, objects, scans)
    # A refined mesh may retain some of the original material slots.
    original = {item["id"]: item["mesh_renderer"]["materials"] for item in objects if "mesh_renderer" in item}
    generated = {u: index for e in entries for u, index in zip(original[e["id"]], e["mats"], strict=True)}
    for path in sorted((assets / "materials").glob("*.material.toml")):
        surface = tomllib.loads(path.read_text(encoding="utf8"))
        name = path.name.removesuffix(".material.toml")
        if name.startswith("spine_"):
            source = binding.SOURCES[name.removeprefix("spine_")]
        elif name in botany.MAPS:
            source = botany.MAPS[name]
        elif name in pantry.BOTTLE_MAPS:
            source = pantry.BOTTLE_MAPS[name]
        elif name == "crown_glass":
            source = None
        elif name in ("ceylon", "earl_grey", "assam"):
            source = "teas"
        elif name in ("gazette", "orbits", "correspondence", "kraft"):
            source = name
        else:
            continue
        generated[surface["uid"]] = len(textures)
        maps = {
            "base": str((scans / (source + ".png")).resolve()) if source else None,
            "normal": None,
            "orm": None,
            "emissive": None,
        }
        textures.append(
            {
                "name": name,
                "alpha_mode": "opaque",
                "tint": surface["base_color"][:3],
                "roughness": surface["roughness"],
                "metallic": surface["metallic"],
                "textures": maps,
                "uv": surface.get("uv_transform", [1.0, 1.0, 0.0, 0.0]),
            }
        )
    books = {}
    for item in entries:
        if item["file"] in replacements:
            item["file"] = str((assets / item["file"]).resolve())
        if item["id"] in assignments:
            item["mats"] = [generated[u] for u in assignments[item["id"]]]
        if not uses_binding(item):
            continue
        volume, cell = binding.edition(item, bindings)
        family = binding.SOURCES[volume]
        if family not in books:
            binding.bound_book(assets, office.RAW / item["file"], family)
            books[family] = str((assets / "models" / (binding.book_name(family) + ".glb")).resolve())
        item["file"] = books[family]
        item["cell"] = cell
        item["mats"].append(generated[bindings[volume]])
    for page in pages:
        if "mesh_renderer" not in page:
            continue
        mat = page.pop("mesh_renderer")["materials"][0]
        mesh = assets / "models" / (page["name"] + ".glb")
        entries.append(dict(page, file=str(mesh.resolve()), mats=[generated[mat]]))
    return manifest


def describe(objects, used, cameras):
    # The offline renderer consumes the same glTFs, named slots, poses and
    # texture paths as Falx. Unconnected UE material parameters stay in the export.
    unique = {v["name"]: v for v in used.values()}
    textures = []
    for v in unique.values():
        src = materials._texture_sources(v)
        cfg = tomllib.loads(materials._material("source", v, src))
        cfg = {k: val for k, val in cfg.items() if not k.endswith("texture")}
        xs = materials._params(v, "scalars")
        lo = materials._get(xs, "roughnessmin", "minroughness", default=0)
        hi = materials._get(xs, "roughnessmax", "maxroughness", default=1)
        textures.append(
            dict(
                cfg,
                tint=materials._tint(v, True),
                name=v["name"],
                textures=src,
                lo=lo,
                hi=hi,
                uv=uv_transform(v),
            )
        )
    idx = {name: i for i, name in enumerate(unique)}
    entries = []
    for item in objects:
        if item["visible"] and "mesh_renderer" in item:
            values = {k: v for k, v in item.items() if k not in ("surfaces", "mesh_renderer")}
            entries.append(dict(values, mats=[idx[k] for k in item["surfaces"]]))
    return {"materials": textures, "objects": entries, "cameras": cameras}


def book_variant(assets, original, cell):
    folder = assets / "materials"
    (path,) = folder.glob(f"*_{original[:8]}.material.toml")
    fields = tomllib.loads(path.read_text(encoding="utf8"))
    uid = fields["uid"] = office.uid(f"book/{original}/{cell}")
    fields["uv_transform"] = [1.0, 1.0, (cell % 3) / 3, (cell // 3) / 8]
    (folder / f"book_{cell:02d}.material.toml").write_text(detail.variant_source(fields), encoding="utf8")
    return uid


def baked_matrix(item):
    # Column-major local-to-world, matching the identity grouping transforms.
    points = occlusion.world_points(
        np.vstack((np.eye(3), np.zeros(3))), (item["position"], item["rotation"], item["scale"])
    )
    matrix = np.eye(4)
    matrix[:3, :3] = points[:3] - points[3]
    matrix[3, :3] = points[3]
    return matrix.ravel().tolist()


def polished_plane(item):
    """Fit the largest upward face of a desk or floor in this export."""
    polished = {
        FLOOR,
        "MI_BlackThorns_DunnOffice_Cabinet004",
        "MI_Furniture_Rich_Cabinet003",
        "MI_Coffeeshop_Table",
    }
    if not item.get("visible") or not polished.intersection(item.get("surfaces", [])):
        return None
    matrix = np.asarray(baked_matrix(item)).reshape(4, 4)
    levels = {}
    for name, (vertices, faces, _) in zip(item["surfaces"], occlusion.geometry(office.RAW / item["file"])):
        if name not in polished:
            continue
        triangles = (vertices @ matrix[:3, :3] + matrix[3, :3])[faces]
        areas = np.cross(triangles[:, 1] - triangles[:, 0], triangles[:, 2] - triangles[:, 0])[:, 1] * 0.5
        flat = np.ptp(triangles[:, :, 1], axis=1) < 0.0002
        for face, area in zip(triangles[flat], areas[flat]):
            if area > 0:
                level = round(float(face[:, 1].mean()), 5)
                levels[level] = levels.get(level, 0) + float(area)
    if not levels or max(levels.values()) < 0.35:
        return None
    plane = matrix @ [0, 1, 0, -max(levels, key=levels.get)]
    return (plane / np.linalg.norm(plane[:3])).tolist()


def filter_chart(rgb):
    """Edge-aware filtering in square-root space. Limit isolated bright rays
    and avoid mixing adjacent receivers even if they share the same prototype."""
    v = np.sqrt(np.maximum(rgb, 0.0))
    h, w = v.shape[:2]
    pad = np.pad(v, ((1, 1), (1, 1), (0, 0)), mode="edge")
    centres = v.mean(axis=2, keepdims=True)
    accum, total = v * 2.0, np.full_like(centres, 2.0)
    for dy in range(3):
        for dx in range(3):
            if dx == dy == 1:
                continue
            n = pad[dy : dy + h, dx : dx + w]
            error = n.mean(axis=2, keepdims=True) - centres
            weight = (1.0 if dx == 1 or dy == 1 else 0.72) / (1.0 + (error / (0.09 + 0.26 * centres)) ** 2)
            accum += n * weight
            total += weight
    return accum / total


def write_texture(path, image, uid, size, srgb=False):
    path.parent.mkdir(exist_ok=True, parents=True)
    image.save(path, compress_level=3)
    if srgb:
        Path(str(path) + ".meta").write_text(materials.texture_meta(uid, srgb=True), encoding="utf8")
        return
    # Irradiance charts encode linear light and have their own atlas dimensions.
    meta = office.fields({"uid": uid, "importer_version": 1, "kind": "texture"})
    meta += "\n[texture]\n" + office.fields(
        {"color_space": "linear", "generate_mips": False, "max_size": size}
    )
    meta += '\n[texture.platforms.android]\nformat = "astc4x4_unorm"\n'
    Path(str(path) + ".meta").write_text(meta, encoding="utf8")


def irradiance(src, assets, *, layer=0):
    """Convert linear bounce and fixed-light passes to per-receiver HDR charts."""
    layout = json.loads((src / "layout.json").read_text(encoding="utf8"))
    bounce, fixed = (np.load(src / (k + ".npy"), mmap_mode="r") for k in ("bounce", "skylight"))
    size = len(bounce)
    if bounce.shape != fixed.shape or fixed.shape != (size, size, 3):
        raise ValueError("Invalid irradiance dimensions")
    contact_path = src / "visibility.npy"
    contact = np.load(contact_path, mmap_mode="r") if contact_path.is_file() else None
    if contact is not None and contact.shape != (size, size):
        raise ValueError("Baked visibility dimensions do not match the GI pass")
    pages = math.ceil(size / 4096)
    tile = size // pages
    bounds = {key: np.rint(np.asarray(uv) * size).astype(int).tolist() for key, uv in layout.items()}
    charts = {}
    for page in range(pages**2):
        origin_x, origin_y = (page % pages) * tile, (page // pages) * tile
        suffix = f"_{page}" if page else ""
        uid = office.uid(f"office diffuse irradiance/{page}") if page else BAKELIGHT
        if layer:
            label = "close" if layer == 1 else f"close{layer}"
            suffix = "_" + label + suffix
            uid = office.uid(f"office {label} diffuse irradiance/{page}")
        pixels = np.zeros((tile, tile, 3 if contact is None else 4), np.uint8)
        if contact is not None:
            pixels[:, :, 3] = 255
        for key, (w, h, x, y) in bounds.items():
            tx, ty = x - origin_x, y - origin_y
            if not (0 <= tx < tile and 0 <= ty < tile):
                continue
            if min(tx, ty, tile - tx - w, tile - ty - h) < 2:
                raise ValueError(f"Receiver {key} crosses an irradiance page boundary")
            # Dilate beyond 0/1 so bilinear sampling never touches another chart.
            region = np.s_[y - 2 : y + h + 2, x - 2 : x + w + 2]
            rgb = np.asarray(bounce[region], np.float32) + fixed[region]
            filtered = filter_chart(rgb)
            # Separate scales retain subtle gradients under the desk and the
            # full range of an intense fixture in the same physical texture.
            peak = max(float(np.max(filtered)), 1.0e-3)
            if not math.isfinite(peak):
                raise ValueError(f"Non-finite irradiance for receiver {key}")
            encoded = np.rint(filtered * (255 / peak))
            output = pixels[ty - 2 : ty + h + 2, tx - 2 : tx + w + 2]
            output[:, :, :3] = np.clip(encoded, 0, 255).astype(np.uint8)
            if contact is not None:
                mask = np.asarray(contact[region], np.float32)
                if not np.all(np.isfinite(mask)):
                    raise ValueError(f"Non-finite visibility for receiver {key}")
                # Store linear visibility separately from the per-instance
                # square-root HDR encoding. RGB-only atlases imply full visibility.
                softened = filter_chart(mask[:, :, None])
                output[:, :, 3] = np.rint(np.clip(softened[:, :, 0] ** 2, 0.0, 1.0) * 255).astype(np.uint8)
            charts[key] = {
                "texture": uid,
                "uv_transform": [w / tile, h / tile, tx / tile, ty / tile],
                "scale": peak**2,
            }
        path = assets / "textures" / f"room_gi{suffix}.png"
        write_texture(path, Image.fromarray(pixels), uid, tile)
    if charts.keys() != layout.keys():
        raise ValueError("Not all irradiance receivers were placed")
    return charts


def room_capture(assets, probe):
    if not probe:
        office.room_probe(assets)
        return
    folder = assets / "env"
    folder.mkdir(exist_ok=True)
    (folder / "room.hdr").write_bytes(probe.read_bytes())
    meta = office.fields({"uid": office.uid("room"), "importer_version": 1, "kind": "hdri"})
    meta += "\n[hdri]\n" + office.fields(
        {"skybox_size": 128, "irradiance_size": 32, "prefilter_size": 256, "brdf_lut_size": 128}
    )
    (folder / "room.hdr.meta").write_text(meta, encoding="utf8")


def rect(scene, group, name, pos, aim, wh, color, power, distance, feather=0.0):
    direction = np.array(aim) - pos
    x, y, z = direction / np.linalg.norm(direction)
    rotation = [math.asin(y), math.atan2(-x, -z), 0.0]
    scene.add(
        name,
        pos,
        rotation,
        parent=group,
        light={
            "kind": "rect",
            "rect_size": wh,
            "source_radius": feather,
            "color": color,
            "intensity": power,
            "range": distance,
            "baked_diffuse": 1.0,
            "cast_shadow": False,
        },
    )


def practical_reflections(scene):
    """Lamp highlights matching Cycles. Diffuse energy is in the static bake."""
    group = scene.group("Local lights")

    def lamp(name, xyz, power, radius, distance, temperature=(1.0, 0.46, 0.145), flicker=0.0, baked=1.0):
        scene.add(
            name,
            xyz,
            parent=group,
            light={
                "kind": "point",
                "color": list(temperature),
                "intensity": power,
                "range": distance,
                "source_radius": radius,
                "baked_diffuse": baked,
                "flicker": flicker,
                "cast_shadow": False,
            },
        )

    for i, (x, z) in enumerate(((-5.73, 13.03), (-12.5, 12.6), (-9.79, 12.76), (-5.1, 2.55))):
        lamp(f"Reading lamp {i + 1}", (x, 1.6, z), 3.1, 0.145, 7.6, baked=0.69)
    for i, pos in enumerate(
        (
            (-9.55, 3.22, 13.19),
            (-5.91, 3.22, 13.19),
            (-12.08, 2.98, 10.4),
            (-12.08, 2.98, 7.37),
            (-12.08, 2.98, 4.3),
            (-3.53, 3.08, 6.24),
            (-3.53, 3.08, 8.98),
        )
    ):
        lamp(f"Sconce {i + 1}", pos, 0.355, 0.102, 4.85)
    for i, pos in enumerate(((-8.68, 1.419, 5.0), (-8.584, 1.598, 4.83), (-8.824, 1.745, 4.84))):
        lamp(f"Candle {i + 1}", pos, 0.051, 0.025, 1.37, (1.0, 0.42, 0.12), 0.105)

    # Reflect the right and left walls and ceiling cards from the reference
    # set in the gilding, walnut, glass and varnished leather.
    rect(
        scene,
        group,
        "Mantel fill",
        [-7.75, 4.48, 9.57],
        [-7.75, 2.78, 13.6],
        [2.55, 1.75],
        [1.0, 0.65, 0.35],
        15.9,
        9.0,
        feather=0.31,
    )
    rect(
        scene,
        group,
        "Study fill",
        [-3.42, 2.55, 5.1],
        [-8.7, 1.56, 10.0],
        [3.2, 2.3],
        [1.0, 0.7, 0.45],
        9.8,
        9.8,
        feather=0.47,
    )
    rect(
        scene,
        group,
        "Skylight fill",
        [-9.7, 4.65, 6.71],
        [-11.1, 0.84, 7.56],
        [2.4, 3.4],
        [0.85, 0.91, 1.0],
        9.9,
        7.7,
        feather=0.44,
    )
    rect(
        scene,
        group,
        "Lamp shade",
        [-9.59, 1.252, 6.73],
        [-9.6, 0.88, 6.75],
        [0.36, 0.36],
        [1.0, 0.52, 0.16],
        1.28,
        2.16,
    )


def lighting(scene, cam, probe):
    scene.add("Office", cam["eye"], camera=cam)
    scene.add(
        "Room bounce",
        environment={
            "ibl": office.uid("room"),
            "ambient_color": [0.61, 0.77, 1.0],
            "ambient_intensity": 0.155,
            "skybox_intensity": 16.85 if probe else 1.1,
            "ibl_intensity": 1.31 if probe else 0.38,
        },
    )
    if probe:
        box = {"position": [-7.86, 1.72, 7.42], "min": [-13.07, -0.19, 0.45], "max": [-2.2, 5.43, 15.87]}
        scene.rows[-1] += "\n[entities.environment.probe]\n" + office.fields(box)
    scene.add(
        "Sunlight",
        rot=[-math.radians(17.5), -math.pi / 2 + math.radians(17.5), 0.0],
        light={
            "kind": "directional",
            "color": [1.0, 0.758, 0.478],
            "intensity": 14.5,
            "cast_shadow": True,
            "shadow_bias": 0.00026,
            "source_radius": 0.013,
        },
    )
    group = scene.group("Local lights")

    def point(name, pos, color, power, radius, distance, **kwargs):
        scene.add(
            name,
            pos,
            parent=group,
            light=dict(
                kind="point",
                color=color,
                intensity=power,
                range=distance,
                source_radius=radius,
                cast_shadow=kwargs.pop("cast_shadow", False),
                **kwargs,
            ),
        )

    point(
        "Hearth",
        [-7.76, 0.48, 13.52],
        [1.0, 0.273, 0.048],
        5.65,
        0.346,
        5.6,
        flicker=0.21,
        cast_shadow=True,
        shadow_bias=0.0014,
    )
    point("Chandelier", [-8.868, 3.65, 7.49], [1.0, 0.57, 0.24], 6.4, 0.68, 7.0, baked_diffuse=0.8)
    point("Tiffany lamp", [-9.594, 1.283, 6.73], [1.0, 0.46, 0.14], 0.489, 0.135, 2.0)
    point("Oil lamp", [-5.36, 1.072, 4.82], [1.0, 0.414, 0.09], 0.33, 0.051, 1.0, flicker=0.072)
    # The broad diffuse contribution of these sources is in the static bake.
    for i, z in enumerate((5.9, 8.9)):
        rect(
            scene,
            group,
            f"Window {i + 1}",
            [-13.29, 2.63, z],
            [-8.7, 2.63, z],
            [1.83, 2.94],
            [0.635, 0.78, 1.0],
            14.0,
            14.0,
        )
    rect(
        scene,
        group,
        "China reflection",
        [-6.01, 1.72, 5.77],
        [-6.16, 0.79, 4.82],
        [0.96, 0.52],
        [0.69, 0.85, 1.0],
        2.86,
        3.2,
        feather=0.086,
    )
    rect(
        scene,
        group,
        "Writing desk",
        [-7.91, 1.9, 2.56],
        [-7.71, 1.12, 4.77],
        [1.64, 1.17],
        [1.0, 0.765, 0.5],
        6.5,
        4.7,
        feather=0.39,
    )


def post_settings():
    return {
        "taa": True,
        "history_weight": 0.91,
        "ao": True,
        "ao_strength": 1.0,
        "ao_full_res": True,
        "max_blur": 16.0,
        "ao_radius": 0.59,
        "ssr": True,
        "ssr_strength": 0.49,
        "ssr_distance": 5.0,
        "exposure_mode": "manual",
        "exposure_ev": 0.76,
        "bloom": True,
        "local_exposure": True,
        "local_radius": 4.5,
        "highlight_contrast": 0.819,
        "shadow_contrast": 1.0,
        "local_detail": 1.12,
        "bloom_intensity": 0.094,
        "bloom_threshold": 1.35,
        "bloom_knee": 0.65,
        "bloom_radius": 1.48,
        "grading": True,
        "saturation": [0.976, 0.99, 0.994, 0.95],
        "contrast": [0.998, 0.993, 0.992, 1.0],
        "vignette": True,
        "vignette_strength": 0.235,
        "sharpen": True,
        "sharpen_strength": 0.12,
        "sharpen_limit": 0.045,
        "fog": True,
        "fog_density": 0.0066,
        "fog_color": [0.099, 0.103, 0.115],
        "fog_sun": 0.94,
        "dust_intensity": 2.38,
        "fog_anisotropy": 0.59,
        "fog_distance": 22.0,
        "exterior_density": 0.0079,
        "exterior_color": [1.72, 2.06, 2.56],
        "filmic": True,
    }


def cameras():
    result = {k: office.camera(*v) for k, v in office.VIEWS.items()}
    frames = film.frames()
    for name in ("porcelain", "bindings", "lamplight", "hearth", "room"):
        shot = [f for f in frames if f["shot"] == name]
        key = shot[len(shot) // 2]
        result[name] = {
            "eye": key["eye"],
            "look_at": key["look_at"],
            "fov_y": key["fov_y"],
            "near": key["near"],
            "far": key["far"],
            "is_main": True,
            "exposure": 1.0,
        }
    result["beauty"] = dict(
        result["room"],
        eye=frames[419]["eye"],
        look_at=frames[419]["look_at"],
        fov_y=2 * math.atan(36 / 22 * 9 / 32),
    )
    result["tea"] = dict(
        result["beauty"], eye=[-5.56, 1.058, 4.356], look_at=[-6.248, 0.925, 4.846], fov_y=0.515
    )
    result["teddy"] = dict(
        result["beauty"], eye=[-5.56, 1.045, 4.44], look_at=[-5.744, 0.932, 4.905], fov_y=0.64
    )
    result["lamp"] = dict(
        result["beauty"], eye=[-9.03, 1.425, 6.166], look_at=[-9.578, 1.369, 6.722], fov_y=0.69
    )
    result["hearthtea"] = dict(
        result["beauty"], eye=[-6.94, 1.044, 10.884], look_at=[-7.73, 0.776, 11.396], fov_y=0.55
    )
    result["letter"] = dict(
        result["beauty"], eye=[-9.77, 1.425, 7.136], look_at=[-9.959, 0.898, 7.516], fov_y=0.645
    )
    result["letters"] = dict(
        result["beauty"], eye=[-5.814, 1.345, 4.081], look_at=[-6.46, 0.808, 4.497], fov_y=0.618
    )
    result["oil"] = dict(
        result["beauty"], eye=[-5.102, 1.161, 4.306], look_at=[-5.362, 1.057, 4.839], fov_y=0.78
    )
    result["candle"] = dict(
        result["beauty"], eye=[-8.02, 1.473, 4.222], look_at=[-8.654, 1.512, 4.88], fov_y=0.689
    )
    result["bottle"] = dict(
        result["beauty"], eye=[-5.943, 1.174, 4.468], look_at=[-5.826, 0.998, 4.997], fov_y=0.797
    )
    result["rim"] = dict(
        result["beauty"], eye=[-5.9, 1.073, 4.865], look_at=[-6.123, 0.837, 4.943], fov_y=0.445
    )
    result["daisy"] = dict(
        result["beauty"],
        eye=[-10.92, 1.4, 8.91],
        look_at=[-12, 1.224, 9.103],
        fov_y=0.573,
        lens=30.5,
        focus=1.025,
        f=5.6,
    )
    result["susan"] = dict(
        result["beauty"],
        eye=[-6.947, 1.177, 10.91],
        look_at=[-7.572, 1.036, 11.69],
        fov_y=0.603,
        lens=29.0,
        focus=0.93,
        f=5.6,
    )
    result["green"] = dict(
        result["beauty"], eye=[-9.86, 1.48, 8.32], look_at=[-11.81, 1.39, 9.97], fov_y=0.77
    )
    result["candleSun"] = dict(
        result["beauty"], eye=[-7.46, 1.616, 3.305], look_at=[-9.61, 1.58, 5.134], fov_y=0.784
    )
    result["avenue"] = dict(
        result["beauty"], eye=[-9.728, 2.3, 11.508], look_at=[-11.05, 2.67, 13.61], fov_y=0.766
    )
    result["academy"] = dict(
        result["beauty"], eye=[-5.122, 2.37, 11.337], look_at=[-4.306, 2.702, 13.63], fov_y=0.742
    )
    result["windowGlass"] = dict(
        result["beauty"], eye=[-9.675, 1.452, 7.16], look_at=[-13.144, 2.07, 6.644], fov_y=0.79
    )
    result["magnifier"] = dict(
        result["beauty"], eye=[-8.404, 1.193, 4.101], look_at=[-8.36, 1.213, 4.58], fov_y=0.526
    )
    return result


def write_views(output, scene_id, cameras):
    """Editor-only camera bookmarks and the same 19 s moves used for Cycles."""
    shots = {
        "porcelain": "茶具与报纸",
        "bindings": "烫金书脊",
        "lamplight": "彩绘台灯",
        "hearth": "壁炉",
        "room": "室内全景",
    }
    marks = []
    frames = film.frames(48)
    for key, label in shots.items():
        take = [frame for frame in frames if frame["shot"] == key]
        marks.append({"id": key, "label": label, "pose": take[len(take) // 2]})
    for key, label in {
        "beauty": "书桌全景",
        "tea": "金边茶瓷",
        "teddy": "绒熊与茶包",
        "lamp": "玻璃灯罩",
        "letter": "手写信笺",
        "hearthtea": "茶几近景",
        "letters": "报纸与星图",
        "green": "窗畔绿植",
        "daisy": "窗边黄花",
        "susan": "炉边花束",
        "oil": "煤油灯",
        "candle": "烛台",
        "magnifier": "黄铜放大镜",
        "candleSun": "逆光烛台",
        "avenue": "林荫道油画",
        "academy": "学院油画",
        "windowGlass": "窗格与庭院",
        "bottle": "接骨木花露",
        "rim": "瓷釉细节",
        "angle": "原始斜角",
        "window": "窗边",
        "fireplace": "壁炉远景",
        "wide": "广角",
    }.items():
        marks.append({"id": key, "label": label, "pose": cameras[key]})
    preview = {
        "scene": scene_id,
        "bookmarks": marks,
        "fps": 48,
        "frames": frames,
        "minimumDensity": 2,
        "aspect": 2.0,
    }
    (output / "settings/views.json").write_text(json.dumps(preview, ensure_ascii=False), encoding="utf8")


def write_manifest(output):
    """Make the loose project directly readable by the editor's HTTP filesystem."""
    manifest = tomllib.loads((output / "project.toml").read_text(encoding="utf8"))
    files = {}
    for path in sorted(output.rglob("*")):
        rel = path.relative_to(output).as_posix()
        if rel.startswith(".") or not path.is_file() or path.is_symlink():
            continue
        files[rel] = hashlib.sha256(path.read_bytes()).hexdigest()[:16]
    manifest["files"] = files
    # A fresh HTTP preview has no derived thumbnails yet. Keep an existing
    # local cache intact, including any assets the user has previewed.
    thumbs = output / ".falx/thumbnails/index.json"
    if not thumbs.exists():
        thumbs.parent.mkdir(parents=True, exist_ok=True)
        thumbs.write_text("{}", encoding="utf8")
    (output / ".falx/manifest.json").write_text(json.dumps(manifest, indent=2), encoding="utf8")


def assemble(args, data, orders, used, items, cams):
    output = args.output
    assets = output / "assets"
    for path in (assets / "scenes", output / "settings", output / "scripts"):
        path.mkdir(exist_ok=True, parents=True)
    if not args.scene_only:
        converted = materials.convert_materials(
            office.RAW, assets, used, profiles={k: surface(v) for k, v in used.items()}
        )
        office.models(data, assets, converted, orders)
        if args.detail:
            detail.install(assets, args.detail)
            for k, mat in converted.items():
                (path,) = (assets / "materials").glob(f"*_{mat[:8]}.material.toml")
                detail.bind(path, used[k]["name"])
    if args.detail:
        for k, info in used.items():
            if info["name"] in detail.PAINTINGS:
                prefix = materials._uid("material/" + k)[:8]
                (path,) = (assets / "materials").glob(f"*_{prefix}.material.toml")
                detail.paint(path, info["name"], args.detail)
    room_capture(assets, args.probe)
    layout = irradiance(args.bake, assets)
    for layer, source in enumerate(args.close_bake, 1):
        # This pass can also introduce new receivers, e.g. the curled
        # sheets. Validate against all scene renderers after adding them.
        layout.update(irradiance(source, assets, layer=layer))
    scene = office.Scene()
    lighting(scene, cams[args.camera], args.probe)
    variants = {}
    cover_meshes = {}
    glass = args.detail and (args.detail / "opal.png").is_file()
    if args.detail:
        spines = binding.spines(assets, args.detail)
        if args.scene_only:
            detail.install(assets, args.detail)
        _, assignments = refine_props(assets, items, args.detail, replace_shade=glass)
    else:
        assignments = {}
    count = 0
    for item in items[len(scene.rows) :]:
        renderer = item.get("mesh_renderer")
        if renderer and item["id"] in assignments:
            renderer["materials"] = assignments[item["id"]]
        if renderer and (plane := polished_plane(item)):
            renderer["reflection_plane"] = plane
        if "cell" in item:
            cell = item["cell"]
            bound = args.detail and uses_binding(item)
            if bound:
                volume, cell = binding.edition(item, spines)
                family = binding.SOURCES[volume]
                if family not in cover_meshes:
                    cover_meshes[family] = binding.bound_book(assets, office.RAW / item["file"], family)
                cover_mesh = cover_meshes[family]
            key = renderer["materials"][0], cell
            if key not in variants:
                variants[key] = book_variant(assets, *key)
            renderer["materials"] = [variants[key]]
            if bound:
                renderer.update(mesh=cover_mesh, materials=[variants[key], spines[volume]])
        components = {"mesh_renderer": renderer} if renderer else {}
        idx = scene.add(
            item["name"],
            item["position"],
            item["rotation"],
            item["scale"],
            item.get("parent"),
            item["visible"],
            **components,
        )
        if idx != item["id"]:
            raise ValueError("Scene order changed before the lightmap receivers")
    receivers = items
    if args.detail:
        receivers = items + append_prints(scene, assets, args.detail)
    for item in receivers:
        idx = item["id"]
        chart = layout.get(str(idx))
        if chart:
            if "mesh_renderer" not in item:
                raise ValueError(f"Bake no longer matches object {idx}")
            lightmap = dict(chart, baked_model=baked_matrix(item))
            scene.rows[idx - 1] += "\n[entities.mesh_renderer.lightmap]\n" + office.fields(lightmap)
            count += 1
    if glass:
        for item in items:
            if item.get("surfaces") == [LAMP]:
                lamp.add_shade(scene, assets, item["id"])
    if count != len(layout):
        raise ValueError("Rebake the current office layout")
    if args.heat:
        hearth.add_fire(scene, assets, args.heat, write_texture, not args.scene_only)
    practical_reflections(scene)
    scene_id = office.uid(data["source"])
    name = "College Office - Late Afternoon"
    header = office.fields({"uid": scene_id, "name": name})
    (assets / "scenes/main.scene.toml").write_text("\n".join([header] + scene.rows), encoding="utf8")
    (output / "project.toml").write_text(
        office.fields({"name": name, "engine_version": "0.2", "entry_scene": scene_id}), encoding="utf8"
    )
    settings = office.fields({"shadow_map_size": 4096, "max_lights": 32, "default_exposure": 1.0})
    (output / "settings/render.toml").write_text(
        settings + "\n[post_process]\n" + office.fields(post_settings()), encoding="utf8"
    )
    (output / "cameras.json").write_text(json.dumps(cams, indent=2), encoding="utf8")
    write_views(output, scene_id, cams)
    write_manifest(output)
    print(f"{count} lightmapped instances, {len(variants)} book variants, main camera {args.camera}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    cams = cameras()
    parser.add_argument("--camera", choices=cams, default="beauty")
    parser.add_argument("--work", type=Path, default=WORK, help="Cycles input and generated model directory")
    parser.add_argument("--output", type=Path, default=WORK / "project")
    parser.add_argument(
        "--close-bake",
        type=Path,
        action="append",
        default=[],
        help="High-density passes in order of increasing priority",
    )
    parser.add_argument("--detail", type=Path, help="optional directory with PNG scans, prints and bindings")
    parser.add_argument("--probe", type=Path, help="HDR room capture for box-projected reflections")
    parser.add_argument("--heat", type=Path, help="directory with 64 heat grids for the fireplace")
    parser.add_argument("--scene-only", action="store_true", help="reuse converted UE materials and meshes")
    action = parser.add_mutually_exclusive_group(required=True)
    action.add_argument("--prepare", action="store_true")
    action.add_argument("--bake", type=Path, help="directory containing the matching Cycles bake")
    args = parser.parse_args()
    data = json.loads((office.RAW / "scene.json").read_text(encoding="utf8"))
    orders, used = office.model_slots(data)
    items = placements(data, orders, used)
    if args.detail:
        for item in items:
            if item["name"] in ("SM_TiengenPaper_Disordered_01", "SM_TiengenPaper_01"):
                # Preserve the original cards in the outliner for comparison.
                item["visible"] = False
            if item["name"] == "SM_NormalStationery" and (args.detail / "correspondence.png").is_file():
                item["visible"] = False
            if item["name"] == "SM_Plant_Potted01_b_21" and (args.detail / "botany.png").is_file():
                # The smaller pot has its soil at y=.803. Only the stems
                # should enter the neck below the rolled brass edge.
                item["position"][1] += 0.091
            if item["name"] == "SM_TiengenPaperHZ":
                item["position"][1] -= 0.0056
    if args.prepare:
        args.work.mkdir(exist_ok=True, parents=True)
        manifest = describe(items, used, cams)
        if args.detail:
            describe_detail(manifest, items, args.detail, args.work)
        (args.work / "input.json").write_text(json.dumps(manifest, indent=1), encoding="utf8")
        (args.work / "track.json").write_text(json.dumps(film.frames(), indent=2), encoding="utf8")
        if args.heat:
            hearth.prepare(args.heat)
        return
    assemble(args, data, orders, used, items, cams)


if __name__ == "__main__":
    main()

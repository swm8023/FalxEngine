"""Render the original College Office cameras and bake their static lighting.

From the repository root, prepare input.json with ue_office_cinematic.py,
then run this script with Blender in background factory-startup mode.
The optional reference and probe use the same heat field as the game.
"""

import argparse
import json
import math
import random
import sys
import time
from math import pi
from math import radians as rad
from pathlib import Path

import bpy
import numpy as np
from mathutils import Euler, Matrix, Vector


def settings():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("job", choices=("bake", "probe", "reference"))
    parser.add_argument("--work", type=Path, default=Path("build/office-film"))
    parser.add_argument("--out", type=Path)
    parser.add_argument("--heat", type=Path)
    parser.add_argument("--device", choices=("CPU", "OPTIX", "CUDA", "HIP", "METAL"), default="CPU")
    parser.add_argument("--config", type=Path, help="Optional overrides for lighting, samples and resolution")
    parser.add_argument("--views", nargs="+", help="Render named stills instead of a movie")
    parser.add_argument("--start", type=int, default=0)
    parser.add_argument("--end", type=int)
    args = parser.parse_args(sys.argv[sys.argv.index("--") + 1 :])
    opt = {
        "exposure": 0.77,
        "fog": 0.0053,
        "alt": 17.5,
        "az": -17.5,
        "skypower": 0.91,
        "portal": 235,
        "sun": 23.0,
        "spines": 26.0,
        "curtain": 6.7,
        "mantel": 55.0,
        "rim": 42.0,
        "table": 29.0,
        "ceiling": 39.0,
        "glow": 0.145,
        "resume": True,
        "threads": 12,
        "start": args.start,
    }
    if args.end is not None:
        opt["end"] = args.end
    if args.job == "bake":
        opt.update(bake=4096, samples=224, direct_samples=96, baked_chandelier=0.8)
    elif args.job == "probe":
        opt.update(samples=46, width=1536, height=768, fog=0.003, threads=11, threshold=0.022)
    else:
        opt.update(samples=64, width=1920, height=960, threshold=0.02)
        if args.views:
            opt["views"] = args.views
        else:
            opt["movie"] = args.work / "track.json"
    if args.config:
        opt.update(json.loads(args.config.read_text(encoding="utf8")))
    return args, opt


def prepare_volumes(folder):
    # OpenVDB is part of the Blender build. Reuse unmodified frames.
    import openvdb

    for i in range(64):
        path = folder / f"hearth_{i + 1:04}.vdb"
        source = folder / f"{i:03}.npy"
        if path.is_file() and path.stat().st_mtime >= source.stat().st_mtime:
            continue
        field = np.load(source).astype(np.float32)
        h = openvdb.FloatGrid()
        h.name = "heat"
        h.copyFromArray(field)
        h.transform = openvdb.createLinearTransform(voxelSize=1 / 116)
        openvdb.write(str(path), grids=[h])


args, opt = settings()
root = Path(__file__).resolve().parents[2]
src = root / "build/office-raw"
out = (args.out or args.work / args.job).resolve()
out.mkdir(exist_ok=True, parents=True)
heat_dir = (args.heat or args.work / "heat").resolve()
data = json.loads((args.work / "input.json").read_text(encoding="utf8"))
# Resolve slot numbers from the manifest to material names before applying
# art direction. UE exports may enumerate packages in a different order.
for item in data["objects"]:
    item["mats"] = [data["materials"][slot]["name"] for slot in item["mats"]]
materials = {m["name"]: m for m in data["materials"]}
baking = args.job == "bake"

bpy.ops.wm.read_factory_settings(use_empty=True)
s = bpy.context.scene
s.render.engine = "CYCLES"
prefs = bpy.context.preferences.addons["cycles"].preferences
if args.device != "CPU":
    prefs.compute_device_type = args.device
    devices = prefs.get_devices_for_type(args.device)
    if not any(d.type == args.device for d in devices):
        raise ValueError(f"{args.device} device unavailable")
    for d in devices:
        d.use = d.type == args.device
    s.cycles.device = "GPU"
else:
    s.cycles.device = "CPU"
    s.render.threads_mode = "FIXED"
    s.render.threads = opt["threads"]
s.cycles.samples = opt.get("samples", 16)
s.cycles.use_denoising = True
s.cycles.denoiser = "OPENIMAGEDENOISE"
s.cycles.denoising_use_gpu = args.device != "CPU"
s.cycles.denoising_prefilter = "ACCURATE"
s.cycles.max_bounces = 8
s.cycles.diffuse_bounces = 4
s.cycles.glossy_bounces = 4
s.cycles.transmission_bounces = 5
s.cycles.transparent_max_bounces = 16
s.cycles.volume_bounces = 1
s.cycles.sample_clamp_indirect = 5.0 if args.job == "reference" else 1.55
s.cycles.sample_clamp_direct = 32.0 if args.job == "reference" else 16.0
s.cycles.blur_glossy = 0.65
s.cycles.use_adaptive_sampling = True
s.cycles.adaptive_threshold = opt.get("threshold", 0.02)
s.render.use_persistent_data = True
s.render.use_simplify = bool(opt.get("limit"))
if s.render.use_simplify:
    s.cycles.texture_limit_render = str(opt["limit"])
s.render.resolution_x = opt.get("width", 1280)
s.render.resolution_y = opt.get("height", 720)
s.render.resolution_percentage = 100
s.render.film_transparent = False
s.render.image_settings.file_format = "PNG"
s.render.image_settings.color_mode = "RGB"
s.render.image_settings.color_depth = "8"
s.view_settings.view_transform = opt.get("view", "AgX")
s.view_settings.look = opt.get("look", "AgX - Medium High Contrast")
s.view_settings.exposure = opt.get("exposure", 0.5)


def vec(x):
    return Vector((x[0], -x[2], x[1]))


def place(name, data):
    obj = bpy.data.objects.new(name, data)
    s.collection.objects.link(obj)
    return obj


def node(tree, typ):
    return tree.nodes.new("ShaderNode" + typ)


def inp(tree, port, value):
    if isinstance(value, bpy.types.NodeSocket):
        tree.links.new(value, port)
    else:
        port.default_value = value


def color(rgb):
    return (*rgb, 1)


class Graph:
    def __init__(self, name):
        self.mat = mat = bpy.data.materials.new(name)
        mat.use_nodes = True
        self.g = mat.node_tree
        self.g.nodes.clear()
        self.out = self.new("OutputMaterial")
        self.bc = self.new("BsdfPrincipled")
        self.surface = self.bc.outputs[0]
        coords = self.new("UVMap")
        coords.uv_map = "UVMap"
        self.uv = coords.outputs[0]

    def new(self, t):
        return node(self.g, t)

    def assign(self, n, key, value):
        inp(self.g, n.inputs[key], value)

    def set(self, key, value):
        self.assign(self.bc, key, value)

    def tex(self, path, mode="Non-Color", uv=None):
        t = self.new("TexImage")
        im = bpy.data.images.load(str(src / path), check_existing=True)
        im.colorspace_settings.name = mode
        im.alpha_mode = "CHANNEL_PACKED"
        t.image = im
        self.assign(t, "Vector", uv or self.uv)
        return t.outputs

    def math(self, op, *inputs):
        m = self.new("Math")
        m.operation = op
        for j, x in enumerate(inputs):
            self.assign(m, j, x)
        return m.outputs[0]

    def vmath(self, op, *inputs):
        m = self.new("VectorMath")
        m.operation = op
        for j, x in enumerate(inputs):
            self.assign(m, j, x)
        return m.outputs[0]

    def mix(self, x, surface):
        m = self.new("MixShader")
        for j, v in enumerate([x, self.surface, surface]):
            self.assign(m, j, v)
        self.surface = m.outputs[0]

    def split(self, v):
        n = self.new("SeparateColor")
        self.assign(n, 0, v)
        return n.outputs

    def emit(self, c, intensity=1):
        self.set("Emission Color", c)
        self.set("Emission Strength", intensity)

    def done(self):
        self.assign(self.out, "Surface", self.surface)
        return self.mat


mcache = {}


def material(i, cell=None):
    if (i, cell) in mcache:
        return mcache[i, cell]
    c = materials[i]
    tex = c["textures"]
    g = Graph(c["name"] + (" " + str(cell) if cell is not None else ""))
    u, v, x, y = c["uv"]
    if cell is not None:
        x = (cell % 3) / 3
        y = (cell // 3) / 8
    if [u, v, x, y] != [1, 1, 0, 0]:
        g.uv = g.vmath("MULTIPLY_ADD", g.uv, (u, v, 1), (x, 1 - v - y, 0))
    tint = c["tint"]
    if i in ("MI_Pirate_School_Library_WallPaper003B", "MI_Pirate_School_Library_WallPaper003"):
        tint = [0.66, 0.61, 0.53]
    if i == "MI_SM_SingleSofa001b":
        tint = [0.5, 0.5, 0.5]
    if i == "MI_BeechTree_Leaf":
        tint = [0.27, 0.39, 0.19]
    if i == "MI_CurtainSet01c":
        tint = [0.69, 0.54, 0.57]
    if i == "MI_Beckland_CraftShop01a_WoodFloor01b":
        tint = [0.4, 0.43, 0.43]
    if i == "MI_Tiengen_Book01a":
        tint = [1.39, 1.24, 1.1]
    if i == "MI_Plant_Potted01_b_05":
        tint = [1.2, 1.13, 0.85]
    if tex["base"]:
        d = g.tex(tex["base"], "sRGB")
        albedo = g.vmath("MULTIPLY", d[0], tint)
        if c["alpha_mode"] == "mask" and i not in (
            "MI_Divination_GlassHZ01A",
            "MI_CandleFire001",
            "MI_Pirate_Schooi_PotionRoom_Kerosene",
            "MI_EV_SimpleLightBeam_Indoor09",
        ):
            g.set("Alpha", g.math("GREATER_THAN", d[1], 0.36))
    else:
        albedo = color(tint)
    g.set("Base Color", albedo)
    if tex["orm"]:
        orm = g.tex(tex["orm"])
        _ao, r, m = g.split(orm[0])
        lo, hi = c["lo"], c["hi"]
        if i == "MI_CurtainSet01c":
            lo = 0.22
            hi = 0.45
        if i in (
            "MI_Pirate_School_PotionRoom_CabinetHZ001",
            "MI_SM_SingleSofa001b",
            "MI_BeckLand_TailorShopSofa01a",
            "MI_Tiengen_Book01a",
            "MI_Tiengen_Tablesandchairs04",
            "MI_Beckland_FlowerShop01a_Light01a",
            "MI_Coffeeshop_LightHZ001",
            "MI_OrderClockAnnex_BrassSouvenirsa001",
            "MI_OrderClockAnnex_BW_Plate001",
            "MI_Telescope_01",
        ):
            lo = 0.085
            hi = 0.81
        if i == "MI_BeechTree_Leaf":
            lo = 0.61
            hi = 1
        if i in (
            "MI_BlackThorns_DunnOffice_Cabinet004",
            "MI_BlackThorns_DunnOffice_Cabinet003",
            "MI_CoffeeTable001",
        ):
            lo = 0.2
            hi = 0.44
        rough = g.math("MULTIPLY_ADD", r, hi - lo, lo)
        rough = g.math("MAXIMUM", rough, 0.135)
        g.set("Roughness", rough)
        g.set(
            "Metallic",
            g.math("MULTIPLY", m, c["metallic"])
            if i
            not in (
                "MI_BeechTree_Leaf",
                "MI_Plant_Potted01_b_05",
                "MI_BeckLand_TrainStationWC_PottedPlants",
                "MI_CurtainSet01c",
            )
            else 0.0,
        )
    else:
        g.set("Roughness", c["roughness"])
    if i in ("ray_florets", "palm_fronds", "leaf_blades", "petioles"):
        t = g.new("BsdfTranslucent")
        g.assign(t, 0, albedo)
        g.mix(0.32 if i != "petioles" else 0.08, t.outputs[0])
    if i == "crown_glass":
        g.set("Transmission Weight", 1.0)
        g.set("IOR", 1.517)
    if i == "cordial_glass":
        g.set("Coat Weight", 0.61)
        g.set("Coat Roughness", 0.125)
    if i == "cordial_seal":
        g.set("Metallic", c["metallic"])
    if i.startswith("spine_"):
        g.set("Metallic", c["metallic"])
        g.set("Coat Weight", 0.0 if c["roughness"] > 0.7 else 0.25)
        g.set("Coat Roughness", 0.292)
    if tex["normal"]:
        nm = g.tex(tex["normal"])
        normal = g.vmath("MULTIPLY_ADD", nm[0], (1, -1, 1), (0, 1, 0))
        mp = g.new("NormalMap")
        g.assign(mp, "Color", normal)
        g.assign(
            mp,
            "Strength",
            (
                0.28
                if i
                in (
                    "MI_Glass002j",
                    "MI_Coffeeshop_Lampshade01",
                    "MI_Divination_GlassHZ01A",
                    "MI_Pirate_Schooi_PotionRoom_Kerosene",
                )
                else 0.77
            )
            * c["normal_scale"],
        )
        g.set("Normal", mp.outputs["Normal"])
    if i in (
        "MI_CommonKitchen_Fireplace001",
        "MI_CommonKitchen_Wood001",
        "MI_CommonKitchen_Window001",
        "MI_CommonKitchen_Wood002",
        "MI_Pirate_School_Library_Wall012_01b",
        "MI_BecklandTheatre_Table001",
        "MI_Window001",
        "MI_Furniture_Rich_Bookcase001",
        "MI_BlackThorns_DunnOffice_Cabinet004",
        "MI_BlackThorns_DunnOffice_Cabinet003",
        "MI_SM_SingleSofa001b",
        "MI_Pirate_School_PotionRoom_CabinetHZ001",
        "MI_BeckLand_TailorShopSofa01a",
        "MI_Coffeeshop_Table",
        "MI_CoffeeTable001",
        "MI_Tiengen_Tablesandchairs04",
        "MI_OrderClockAnnex_Cabinet001",
        "MI_Coffeeshop_LightHZ001",
        "MI_Pirate_School_Library_Shelf001_02",
        "MI_Pirate_School_PotionRoom_House001_C",
        "MI_OrderClockAnnex_BrassSouvenirsa001",
        "MI_Clocklamp005",
        "MI_Beckland_CraftShop01a_WoodFloor01b",
        "MI_Tiengen_Book01a",
    ):
        g.set(
            "Coat Weight",
            0.36
            if i
            in (
                "MI_BlackThorns_DunnOffice_Cabinet004",
                "MI_BlackThorns_DunnOffice_Cabinet003",
                "MI_SM_SingleSofa001b",
                "MI_BeckLand_TailorShopSofa01a",
                "MI_Beckland_CraftShop01a_WoodFloor01b",
            )
            else 0.19,
        )
        g.set("Coat Roughness", 0.24 if i != "MI_Beckland_CraftShop01a_WoodFloor01b" else 0.29)
    if i in (
        "MI_Carpet003",
        "MI_Carpet001",
        "MI_CurtainSet01c",
        "MI_SM_SingleSofa001b",
        "MI_BeckLand_TailorShopSofa01a",
    ):
        g.set("Sheen Weight", 0.29 if i == "MI_CurtainSet01c" else 0.15)
        g.set("Sheen Roughness", 0.44)
        g.set("Sheen Tint", (0.8, 0.36, 0.24, 1) if i == "MI_CurtainSet01c" else (0.76, 0.67, 0.52, 1))
    if i in (
        "MI_BeechTree_Leaf",
        "MI_Plant_Potted01_b_05",
        "MI_BeckLand_TrainStationWC_PottedPlants",
        "MI_CurtainSet01c",
    ):
        t = g.new("BsdfTranslucent")
        g.assign(t, 0, albedo)
        g.mix(0.115 if i == "MI_CurtainSet01c" else 0.34, t.outputs[0])
    if tex["emissive"]:
        e = g.tex(tex["emissive"], "sRGB")
        tint = (
            [9, 4.2, 1.14]
            if i in ("MI_FloorLamp01b", "MI_FloorLamp01", "MI_BlackThoms_FloorLamp02")
            else [8.85, 3.72, 0.5]
            if i == "MI_Beckland_FirWood001_fire"
            else c["emissive_factor"]
        )
        g.emit(g.vmath("MULTIPLY", e[0], tint))
    if i == "MI_BecklandTheatre_Table001":
        # Restrict lamp glow to the stained glass in the dome.
        z = g.new("SeparateXYZ")
        g.assign(z, 0, g.new("TexCoord").outputs["Generated"])
        g.emit(g.vmath("MULTIPLY", albedo, (3.2, 1.84, 0.65)), g.math("GREATER_THAN", z.outputs[1], 0.61))
    if i == "MI_Beckland_FlowerShop01a_Light01a":
        g.emit((1.0, 0.52, 0.17, 1), g.math("MULTIPLY", orm[1], 19.0))
    if i == "MI_Coffeeshop_Lampshade01":
        g.emit(g.vmath("MULTIPLY", d[0], (24, 13, 5)))
    if i in ("MI_Glass002j", "MI_Divination_GlassHZ01A", "MI_Pirate_Schooi_PotionRoom_Kerosene"):
        g.set("Metallic", 0.07)
        g.set("Roughness", 0.17)
        g.set("IOR", 1.48)
        g.set("Transmission Weight", 0.55)
        g.set("Base Color", (0.69, 0.81, 0.86, 1) if i == "MI_Glass002j" else (0.97, 0.78, 0.47, 1))
        lt = g.new("LightPath")
        tr = g.new("BsdfTransparent")
        opacity = g.math("MULTIPLY_ADD", m, -0.54, 0.83) if i == "MI_Glass002j" else 0.79
        g.mix(g.math("MAXIMUM", opacity, lt.outputs["Is Shadow Ray"]), tr.outputs[0])
    # Neutral receiver on the first hit only, so a metallic texel still
    # stores irradiance and removing metal does not reveal black seams.
    if baking and i not in (
        "MI_BackGround005_A",
        "MI_BackGround006_A",
        "MI_BeechTree_Leaf",
        "MI_Glass002j",
        "MI_Coffeeshop_Lampshade01",
        "MI_Lamp_018_A",
        "MI_Divination_GlassHZ01A",
        "MI_CandleFire001",
        "MI_Pirate_Schooi_PotionRoom_Kerosene",
        "MI_EV_SimpleLightBeam_Indoor09",
    ):
        lt = g.new("LightPath")
        lambert = g.new("BsdfDiffuse")
        g.assign(lambert, "Color", (1.0, 1.0, 1.0, 1.0))
        g.mix(lt.outputs["Is Camera Ray"], lambert.outputs[0])
    mcache[i, cell] = g.done()
    return g.mat


cache = {}


def meshes(file, mirrored):
    if (file, mirrored) in cache:
        return cache[file, mirrored]
    b = (src / file).read_bytes()
    n = int.from_bytes(b[12:16], "little")
    h = json.loads(b[20 : 20 + n])
    base = 28 + n

    def read(idx, num):
        a = h["accessors"][idx]
        v = h["bufferViews"][a["bufferView"]]
        dtype = np.dtype({5121: "u1", 5123: "<u2", 5125: "<u4", 5126: "<f4"}[a["componentType"]])
        offset = base + v.get("byteOffset", 0) + a.get("byteOffset", 0)
        return np.ndarray(
            (a["count"], num), dtype, b, offset, (v.get("byteStride", dtype.itemsize * num), dtype.itemsize)
        )

    result = []
    for j, p in enumerate(h["meshes"][0]["primitives"]):
        a = p["attributes"]
        v = read(a["POSITION"], 3)
        f = read(p["indices"], 1).reshape(-1, 3).astype(np.int32)
        if mirrored:
            # Joining negatively scaled objects into a single Cycles receiver
            # otherwise turns the illuminated front into a back face. Reflect
            # positions and normals in local X and reverse each winding once.
            v = v.copy()
            v[:, 0] *= -1
            f = f[:, [0, 2, 1]]
        mesh = bpy.data.meshes.new(Path(file).stem)
        mesh.vertices.add(len(v))
        mesh.vertices.foreach_set("co", v.flatten())
        mesh.loops.add(f.size)
        mesh.loops.foreach_set("vertex_index", f.flatten())
        mesh.polygons.add(len(f))
        mesh.polygons.foreach_set("loop_start", np.arange(0, f.size, 3, dtype=np.int32))
        if "TEXCOORD_0" in a:
            u0 = read(a["TEXCOORD_0"], 2)[f.flatten()]
            u0[:, 1] = 1 - u0[:, 1]
            layer = mesh.uv_layers.new(name="UVMap")
            layer.data.foreach_set("uv", u0.flatten())
        if baking and "TEXCOORD_1" in a and "TEXCOORD_0" in a:
            u1 = read(a["TEXCOORD_1"], 2)[f.flatten()]
            if u1.min() > -0.04 and u1.max() < 1.04:
                u1[:, 1] = 1 - u1[:, 1]
                layer = mesh.uv_layers.new(name="Lightmap")
                layer.data.foreach_set("uv", u1.flatten())
        mesh.update()
        if "NORMAL" in a:
            mesh.polygons.foreach_set("use_smooth", np.ones(len(f), dtype=bool))
            normals = read(a["NORMAL"], 3)
            if mirrored:
                normals = normals.copy()
                normals[:, 0] *= -1
            mesh.normals_split_custom_set_from_vertices(normals.tolist())
        mesh.materials.append(None)
        result.append(mesh)
    cache[file, mirrored] = result
    return result


pitch = Matrix.Rotation(pi / 2, 4, "X")
receivers = {}
for item in data["objects"]:
    scale = Vector(item["scale"])
    mirrored = math.prod(scale) < 0
    if mirrored:
        scale.x = -scale.x
    file = item["file"]
    meshes0 = meshes(file, mirrored)
    for j, m in enumerate(item["mats"]):
        name = f"{item['id']}_{item['name']}"
        obj = place(name, meshes0[j])
        obj.matrix_world = pitch @ Matrix.LocRotScale(
            Vector(item["position"]), Euler(item["rotation"], "XYZ"), scale
        )
        obj.material_slots[0].link = "OBJECT"
        obj.material_slots[0].material = material(m, item.get("cell") if m == "MI_Tiengen_Book01a" else None)
        if m in ("MI_BackGround005_A", "MI_BackGround006_A", "MI_Glass002j", "crown_glass"):
            obj.visible_shadow = False
        if (
            baking
            and obj.data.uv_layers.get("Lightmap")
            and m
            not in (
                "MI_BackGround005_A",
                "MI_Floor001",
                "MI_Tiengen_CemeteryDoor_01",
                "MI_ConcreteWall003",
                "MI_BackGround006_A",
                "MI_SM_Tiengen_University_Gate",
                "MI_ConcreteWall006",
                "MI_BeechTree_Trunk",
                "MI_BeechTree_Leaf",
                "MI_Glass002j",
                "MI_Coffeeshop_Lampshade01",
                "MI_Lamp_018_A",
                "MI_Divination_GlassHZ01A",
                "MI_CandleFire001",
                "MI_Pirate_Schooi_PotionRoom_Kerosene",
                "MI_EV_SimpleLightBeam_Indoor09",
            )
            and -16 < item["position"][0] < 0
            and -1 < item["position"][2] < 16
        ):
            receivers.setdefault(item["id"], []).append(obj)

print("STUDIO", len(s.objects), "objects", len(mcache), "materials", flush=True)
world = bpy.data.worlds.new("Late afternoon")
s.world = world
world.use_nodes = True
g = world.node_tree
g.nodes.clear()
wo = node(g, "OutputWorld")
bg = node(g, "Background")
bg.inputs["Color"].default_value = color(opt.get("sky", [0.44, 0.64, 1.0]))
bg.inputs["Strength"].default_value = opt.get("skypower", 1.45)
g.links.new(bg.outputs[0], wo.inputs["Surface"])


def light(name, p, kind, power, c, area, look=None):
    d = bpy.data.lights.new(name, kind)
    d.energy = power
    d.color = c
    ob = place(name, d)
    ob.location = vec(p)
    if look is not None:
        ob.rotation_euler = (vec(look) - vec(p)).to_track_quat("-Z", "Y").to_euler()
    if kind == "SUN":
        d.angle = rad(area)
    elif kind == "AREA":
        d.shape = "RECTANGLE"
        d.size = area[0]
        d.size_y = area[1]
    else:
        d.shadow_soft_size = area
    return ob


alt = rad(opt.get("alt", 22))
az = rad(opt.get("az", 25))
light(
    "Sun through the windows",
    (0, 0, 0),
    "SUN",
    opt.get("sun", 19),
    opt.get("suncolor", [1, 0.744, 0.46]),
    opt.get("sunangle", 1.6),
    (math.cos(alt) * math.cos(az), -math.sin(alt), math.cos(alt) * math.sin(az)),
)
for z in (5.9, 8.9):
    light(
        "Blue skylight",
        (-13.41, 2.56, z),
        "AREA",
        opt.get("portal", 205),
        (0.53, 0.74, 1.0),
        (1.84, 2.93),
        (-8.7, 1.88, z),
    )
gold = (1, 0.46, 0.14)
lamps = opt.get("lamps", 1.0)
for x, z in [(-5.73, 13.03), (-12.5, 12.6), (-9.79, 12.76), (-5.1, 2.55)]:
    light("Reading lamp", (x, 1.6, z), "POINT", lamps * 21, gold, 0.136)
for x, y, z in [
    (-9.55, 3.22, 13.19),
    (-5.91, 3.22, 13.19),
    (-12.08, 2.98, 10.4),
    (-12.08, 2.98, 7.37),
    (-12.08, 2.98, 4.3),
    (-3.53, 3.08, 6.24),
    (-3.53, 3.08, 8.98),
]:
    light("Sconce", (x, y, z), "POINT", lamps * 3.25, gold, 0.103)
light("Chandelier", (-8.868, 3.65, 7.49), "POINT", lamps * 76, (1.0, 0.57, 0.24), 0.68)
light("Desk lamp", (-9.594, 1.283, 6.73), "POINT", lamps * 6, gold, 0.135)
light("Hearth", (-7.77, 0.45, 13.68), "POINT", opt.get("fire", 26), (1, 0.25, 0.042), 0.405)


def panel(p, d, size, color, power):
    return light("Bounce", p, "AREA", power, color, size, d)


panel((-6.49, 3.84, 3.48), (-7.11, 0.89, 4.63), (2.85, 1.68), (1, 0.71, 0.47), opt.get("table", 43.0))
panel((-3.42, 2.55, 5.1), (-8.7, 1.56, 10.0), (3.2, 2.3), (1.0, 0.7, 0.45), opt.get("rim", 96.0))
panel((-7.75, 4.48, 9.57), (-7.75, 2.78, 13.6), (2.55, 1.75), (1, 0.65, 0.35), opt.get("mantel", 80.0))
panel((-9.7, 4.65, 6.71), (-11.1, 0.84, 7.56), (2.4, 3.4), (0.85, 0.91, 1.0), opt.get("ceiling", 45.0))
panel((-11.3, 3.35, 8.27), (-12.71, 3.62, 5.65), (0.5, 2.6), (1, 0.74, 0.49), opt.get("curtain", 15.0))
panel((-11.3, 3.35, 6.41), (-12.71, 3.62, 9.78), (0.5, 2.6), (1, 0.74, 0.49), opt.get("curtain", 15.0))
panel((-9.56, 1.42, 6.7), (-9.6, 0.88, 6.75), (0.36, 0.36), (1.0, 0.52, 0.16), 6)
light("Kerosene", (-5.36, 1.072, 4.82), "POINT", 3.1, (1, 0.414, 0.09), 0.051)
for t in [(-8.68, 1.419, 5), (-8.584, 1.598, 4.83), (-8.824, 1.745, 4.84)]:
    light("Wax", t, "POINT", 0.61, (1, 0.42, 0.12), 0.023)


def wick(p, height, r):
    g = Graph("Candle flame")
    tex = g.new("TexCoord").outputs["Generated"]
    z = g.new("SeparateXYZ")
    g.assign(z, 0, tex)
    lum = g.math("SUBTRACT", 1.0, z.outputs[2])
    g.emit(
        g.vmath("MULTIPLY_ADD", g.vmath("MULTIPLY", (1, 1, 1), lum), (0, 1.0, 0.46), (1.0, 0.14, 0.03)),
        g.math("MULTIPLY_ADD", lum, 15.0, 3.0),
    )
    mat = g.done()
    bpy.ops.mesh.primitive_uv_sphere_add(segments=16, ring_count=16, location=vec(p))
    ob = bpy.context.object
    ob.name = "Wick"
    ob.data.materials.append(mat)
    for v in ob.data.vertices:
        t = (v.co.z + 1) / 2
        w = r * (1 - t**1.01) * 1.34
        v.co.x = v.co.x * w + r * 0.42 * t * t
        v.co.y = v.co.y * w
        v.co.z = height * t
    ob.visible_shadow = False
    return ob


wicks = []
for p in [(-8.6818, 1.3662, 4.998), (-8.5829, 1.5511, 4.828), (-8.803, 1.6983, 4.8446)]:
    wicks.append(wick(p, 0.072, 0.014))
wicks.append(wick((-5.3516, 1.0, 4.835), 0.102, 0.021))
panel((-6.58, 2.13, 10.81), (-7.7, 0.82, 11.4), (0.55, 0.85), (1.0, 0.75, 0.42), opt.get("hearth_fill", 8.0))
panel((-7.91, 1.9, 2.56), (-7.71, 1.12, 4.77), (1.64, 1.17), (1, 0.82, 0.61), opt.get("spines", 49.0))
panel((-6.01, 1.72, 5.77), (-6.16, 0.79, 4.82), (0.96, 0.52), (0.71, 0.87, 1.0), opt.get("porcelain", 9.0))
# Draw-independent, receiver-specific Lambertian irradiance for the room.


def bake():
    sys.path.insert(0, str(Path(__file__).resolve().parent))
    from ue_office_atlas import atlas_layout, select_receivers

    size = opt["bake"]
    pad = max(3, size // 588)
    s.cycles.use_denoising = False
    s.cycles.use_adaptive_sampling = False
    areas = {}
    for item in data["objects"]:
        k = item["id"]
        if not receivers.get(k):
            continue
        p = item["position"]
        areas[k] = 0.0
        for ob in receivers[k]:
            me = ob.data
            scale = ob.matrix_world
            pts = np.empty(len(me.vertices) * 3, np.float32)
            me.vertices.foreach_get("co", pts)
            verts = pts.reshape((-1, 3)) @ np.array(scale.to_3x3()).T
            ids = np.empty(len(me.loops), np.int32)
            me.loops.foreach_get("vertex_index", ids)
            a, b, c = verts[ids.reshape((-1, 3))].transpose(1, 0, 2)
            areas[k] += np.linalg.norm(np.cross(b - a, c - a), axis=1).sum() * 0.5
        # Allocate more texels to the two desks, hearth and camera-facing props.
        front = 3.7 < p[2] < 12.7 and 0.2 < p[1] < 2.2
        priority = 1.8 if front else 0.74
        if "MI_Tiengen_Book01a" in item["mats"] and p[2] < 3.0:
            priority = 0.35
        if any(
            m in item["mats"]
            for m in [
                "MI_CommonKitchen_Fireplace001",
                "MI_BecklandTheatre_Table001",
                "MI_BlackThorns_DunnOffice_Cabinet004",
                "MI_BlackThorns_DunnOffice_Cabinet003",
                "MI_BeckLand_TailorShopSofa01a",
                "MI_Coffeeshop_Table",
                "MI_Tiengen_Tablesandchairs04",
                "MI_CurtainSet01c",
                "MI_Beckland_CraftShop01a_WoodFloor01b",
            ]
        ):
            priority = 1.5
        areas[k] = max(0.20, min(areas[k], 42.0)) * priority
        if "MI_Beckland_CraftShop01a_WoodFloor01b" in item["mats"]:
            areas[k] = 146.0
        if "MI_Carpet003" in item["mats"] or "MI_Carpet001" in item["mats"]:
            areas[k] = 38.0
        if (
            any(
                m in item["mats"]
                for m in (
                    "MI_BecklandTheatre_Table001",
                    "MI_Tiengen_Plate01a",
                    "MI_Telescope_01",
                    "MI_OrderClockAnnex_BrassSouvenirsa001",
                    "MI_Coffeeshop_ShowboxHZ001",
                    "MI_TiengenPaper_Disordered",
                    "MI_Cabinet001",
                    "MI_Toy001",
                    "MI_Toy002",
                )
            )
            and front
        ):
            areas[k] = max(areas[k], 5.0)
        if "MI_BlackThames_Ceiling001" in item["mats"]:
            areas[k] *= 0.34
        if any(m in item["mats"] for m in ("gazette", "orbits")):
            areas[k] = 2.8
        if any(
            m in item["mats"] for m in ("MI_BeckLand_TrainStationWC_PottedPlants", "MI_Plant_Potted01_b_05")
        ):
            areas[k] = 12.0
        if "MI_BlackThorns_DunnOffice_Cabinet004" in item["mats"]:
            areas[k] = 100.0
        if "MI_BlackThorns_DunnOffice_Cabinet003" in item["mats"]:
            areas[k] = 76.0
        if front and "MI_Tiengen_Book01a" in item["mats"]:
            areas[k] = max(1.9, areas[k])
    if "receivers" in opt:
        areas = select_receivers(data["objects"], areas, opt["receivers"])
    atlas = atlas_layout(areas, size, pad)
    if not atlas:
        raise ValueError("Atlas too small")
    layout = out / "layout.json"
    if opt.get("contact_only"):
        saved = json.loads(layout.read_text(encoding="utf8"))
        if json.dumps(atlas) != json.dumps(saved):
            raise ValueError("The GI pass and the contact pass have different layouts")
    else:
        layout.write_text(json.dumps(atlas))
    print("LIGHTMAP", len(atlas), "receiver sets", size, "px", flush=True)
    # Copy each shared mesh once per placement, then join the receivers: only
    # one scene sync per Cycles bake, no camera-based visibility assumptions.
    bpy.ops.object.select_all(action="DESELECT")
    for k, (u, v, x, y) in atlas.items():
        for ob in receivers[k]:
            ma = ob.material_slots[0].material
            me = ob.data.copy()
            ob.data = me
            ob.material_slots[0].link = "DATA"
            ob.material_slots[0].material = ma
            layer = me.uv_layers["Lightmap"]
            uv = np.empty(len(me.loops) * 2, np.float32)
            layer.data.foreach_get("uv", uv)
            uv = uv.reshape(-1, 2)
            uv[:, 0] = np.clip(uv[:, 0], 0, 1) * u + x
            uv[:, 1] = np.clip(uv[:, 1], 0, 1) * v + 1.0 - y - v
            layer.data.foreach_set("uv", uv.flatten())
            me.uv_layers.active = layer
            me.uv_layers["UVMap"].active_render = True
            ob.select_set(True)
    bpy.context.view_layer.objects.active = max(
        bpy.context.selected_objects, key=lambda o: len(o.data.vertices)
    )
    bpy.ops.object.join()
    obj = bpy.context.active_object
    print("LIGHTMAP joined", len(obj.data.polygons), len(obj.material_slots), flush=True)
    dest = bpy.data.images.new(
        "irradiance", width=size, height=size, alpha=False, float_buffer=True, is_data=True
    )
    for mat in obj.data.materials:
        if mat:
            tree = mat.node_tree
            tex = tree.nodes.new("ShaderNodeTexImage")
            tex.image = dest
            tex.select = True
            tree.nodes.active = tex

    def run(name, mode):
        t = time.perf_counter()
        print("LIGHTMAP start", name, s.cycles.samples, flush=True)
        passes = {"type": "EMIT"} if mode == "CONTACT" else {"type": "DIFFUSE", "pass_filter": {mode}}
        bpy.ops.object.bake(**passes, margin=pad, margin_type="EXTEND", use_clear=True, uv_layer="Lightmap")
        pixels = np.empty(size * size * 4, np.float32)
        dest.pixels.foreach_get(pixels)
        a = pixels.reshape((size, size, 4))[::-1, :, :3]
        # A full percentile partition of an 8K bake allocates another 768 MiB
        # just to print diagnostics. Sample only this summary, never the image.
        stride = max(1, size // 1024)
        print(
            "LIGHTMAP",
            name,
            np.percentile(a[::stride, ::stride], [10, 50, 90, 99, 99.9, 100]),
            time.perf_counter() - t,
            flush=True,
        )
        if mode == "CONTACT":
            a = a[:, :, 0]
        lo, hi = float(a.min()), float(a.max())
        if not (-65504 <= lo <= hi <= 65504):
            raise ValueError("Invalid irradiance for " + name)
        path = out / (name + ".npy")
        tmp = path.with_suffix(".tmp")
        with tmp.open("wb") as stream:
            np.lib.format.write_array_header_1_0(
                stream, {"descr": "<f2", "fortran_order": False, "shape": a.shape}
            )
            for row in range(0, size, 256):
                stream.write(a[row : row + 256].astype("<f2").tobytes())
        tmp.replace(path)

    def contacts():
        """Short-range hemisphere visibility for the unresolved part of the light probe."""
        for mat in set(obj.data.materials):
            if mat is None:
                continue
            tree = mat.node_tree
            output = next(n for n in tree.nodes if n.type == "OUTPUT_MATERIAL" and n.is_active_output)
            ao = node(tree, "AmbientOcclusion")
            ao.inputs["Distance"].default_value = opt.get("contact_radius", 0.112)
            ao.samples = 4
            emitter = node(tree, "Emission")
            tree.links.new(ao.outputs["AO"], emitter.inputs["Color"])
            # Preserve the existing visibility of masked blockers for secondary rays.
            mix = node(tree, "MixShader")
            tree.links.new(node(tree, "LightPath").outputs["Is Camera Ray"], mix.inputs[0])
            tree.links.new(output.inputs["Surface"].links[0].from_socket, mix.inputs[1])
            tree.links.new(emitter.outputs[0], mix.inputs[2])
            tree.links.new(mix.outputs[0], output.inputs["Surface"])
        s.cycles.samples = opt["contact_samples"]
        run("visibility", "CONTACT")

    if opt.get("contact_only"):
        contacts()
        return
    run("bounce", "INDIRECT")
    # Leave the sun, hearth and key practical emitters for real-time shading.
    for lamp in bpy.data.lights:
        if lamp.name.startswith("Chandelier"):
            lamp.energy *= opt.get("baked_chandelier", 0.8)
        if lamp.name.split(".")[0] in ("Sun through the windows", "Hearth", "Desk lamp", "Kerosene"):
            lamp.energy = 0
    s.cycles.samples = opt.get("direct_samples", 16)
    run("skylight", "DIRECT")
    if opt.get("contact_samples", 0) > 0:
        contacts()


if baking:
    bake()
else:
    prepare_volumes(heat_dir)
    density = opt.get("fog", 0.012)
    if density:
        bpy.ops.mesh.primitive_cube_add(size=1, location=vec((-7.75, 2.37, 7.42)))
        fog = bpy.context.object
        fog.name = "Dust in the air"
        fog.dimensions = (10.7, 13.2, 5.26)
        g = Graph("Air")
        vo = g.new("VolumeScatter")
        g.assign(vo, "Density", density)
        g.assign(vo, "Anisotropy", opt.get("anisotropy", 0.47))
        g.assign(vo, "Color", (0.96, 0.98, 1.0, 1.0))
        g.assign(g.out, "Volume", vo.outputs[0])
        fog.data.materials.append(g.mat)

    def hearth():
        d = bpy.data.volumes.new("Embers")
        d.filepath = str(heat_dir / "hearth_0001.vdb")
        d.is_sequence = True
        d.frame_start = 1
        d.frame_duration = 64
        d.sequence_mode = "REPEAT"
        obj = place("Flame", d)
        obj.location = vec((-7.775 - 0.8, -0.005, 14.03 + 0.33))
        g = Graph("Firelight")
        g.mat.cycles.emission_sampling = "NONE"
        heat = g.new("Attribute")
        heat.attribute_name = "heat"
        f = g.math("POWER", g.math("MULTIPLY", heat.outputs["Fac"], 0.855), 1.73)
        vo = g.new("VolumePrincipled")
        g.assign(vo, "Density", 0.0)
        c = g.vmath(
            "MULTIPLY_ADD", g.vmath("MULTIPLY", (0, 1.0, 1.0), f), (0, 0.33, 0.053), (1.0, 0.142, 0.009)
        )
        g.assign(vo, "Emission Color", c)
        g.assign(vo, "Emission Strength", g.math("MULTIPLY", f, opt.get("flame", 45.0)))
        g.assign(g.out, "Volume", vo.outputs[0])
        obj.data.materials.append(g.mat)
        return obj

    firebox = hearth()


def probe():
    camera = bpy.data.cameras.new("Office probe")
    camera.type = "PANO"
    camera.panorama_type = "EQUIRECTANGULAR"
    camera.clip_start = 0.06
    s.camera = place("Capture", camera)
    s.camera.location = vec(opt.get("center", [-7.86, 1.72, 7.42]))
    s.camera.rotation_euler = vec((1, 0, 0)).to_track_quat("-Z", "Y").to_euler()
    s.cycles.denoising_use_gpu = False
    s.render.threads_mode = "FIXED"
    s.render.threads = opt.get("threads", 10)
    s.render.image_settings.file_format = "HDR"
    s.render.filepath = str(out / "room.hdr")
    bpy.ops.render.render(write_still=True)
    s.render.image_settings.file_format = "PNG"
    bpy.data.images["Render Result"].save_render(filepath=str(out / "probe.png"))


if args.job == "probe":
    probe()
if args.job == "reference":

    def effects():
        s.compositing_node_group = tree = bpy.data.node_groups.new("Lens", "CompositorNodeTree")
        tree.interface.new_socket(name="Image", in_out="OUTPUT", socket_type="NodeSocketColor")
        out = tree.nodes.new("NodeGroupOutput")
        src = tree.nodes.new("CompositorNodeRLayers")
        n = tree.nodes.new("CompositorNodeGlare")
        n.inputs["Type"].default_value = "Fog Glow"
        n.inputs["Threshold"].default_value = 1.55
        n.inputs["Size"].default_value = 0.32
        n.inputs["Strength"].default_value = opt.get("glow", 0.17)
        tree.links.new(src.outputs["Image"], n.inputs["Image"])
        tree.links.new(n.outputs["Image"], out.inputs[0])

    if opt.get("glow", 0.17):
        effects()

    def motes():
        rng = random.Random(35)
        verts = []
        faces = []
        for i in range(1050):
            x = rng.uniform(-12.5, -6.0)
            y = rng.uniform(0.4, 3.25)
            z = rng.uniform(5.0, 10.0)
            # A few glints where the sun crosses the room.
            if (
                abs(((z - 4.26) - math.tan(az) * (x + 12.8)) % 3.0 - 1.5) > 1
                or y + math.tan(alt) * (x + 12.8) > 3.8
            ):
                continue
            p = vec((x, y, z))
            r = 0.00065 + 0.0015 * rng.random() ** 4
            b = len(verts)
            verts.extend([p + Vector(v) * r for v in [(1, 1, 1), (-1, -1, 1), (-1, 1, -1), (1, -1, -1)]])
            faces.extend([(b, b + 1, b + 2), (b, b + 2, b + 3), (b, b + 3, b + 1), (b + 1, b + 3, b + 2)])
        mesh = bpy.data.meshes.new("Dust")
        mesh.from_pydata(verts, [], faces)
        mesh.update()
        g = Graph("Backlit")
        g.set("Base Color", (0.88, 0.77, 0.63, 1.0))
        g.set("Roughness", 0.93)
        sub = g.new("BsdfTranslucent")
        g.assign(sub, 0, (1.0, 0.86, 0.72, 1.0))
        g.mix(0.6, sub.outputs[0])
        mesh.materials.append(g.done())
        obj = place("Dust", mesh)
        obj.visible_shadow = False
        return obj

    dust = motes()
    cam = bpy.data.cameras.new("Lens")
    eye = place("Camera", cam)
    s.camera = eye
    cam.sensor_fit = "HORIZONTAL"
    cam.sensor_width = 36
    cam.clip_start = 0.025
    cam.clip_end = 220
    cam.dof.aperture_blades = 9

    def render(name, c):
        frame = c.get("frame", 11)
        s.frame_set(frame)
        t = frame / 24.0
        dust.location = (0.113 * math.sin(0.773 * t), 0.054 * math.cos(1.1 * t), -0.02 * t)
        bpy.data.lights["Hearth"].energy = opt.get("fire", 26) * (
            0.98 + 0.095 * math.cos(t * 8.3) + 0.057 * math.cos(t * 17.55) + 0.041 * math.sin(t * 28.2)
        )
        bpy.data.lights["Kerosene"].energy = 2.08 * (
            0.98 + 0.042 * math.sin(t * 6.6) + 0.029 * math.cos(t * 17.1)
        )
        for j, ob in enumerate(wicks):
            ob.scale.z = 1.0 + 0.055 * math.cos(frame * 0.776 + 3 * j) + 0.09 * math.sin(frame * 0.24 + j)
            ob.rotation_euler[1] = 0.092 * math.sin(frame * 0.31 + j) + 0.035 * math.sin(frame * 0.94 + j)
        eye.location = vec(c["eye"])
        d = vec(c["look_at"]) - eye.location
        eye.rotation_euler = d.to_track_quat("-Z", "Y").to_euler()
        cam.lens = c.get(
            "lens", 18 * s.render.resolution_y / s.render.resolution_x / math.tan(c.get("fov_y", 0.88) / 2)
        )
        cam.dof.use_dof = c.get("f", opt.get("f", 0)) > 0
        cam.dof.focus_distance = c.get("focus", d.length)
        cam.dof.aperture_fstop = c.get("f", opt.get("f", 4))
        s.render.filepath = str(out / (name + ".png"))
        if opt.get("resume", False) and Path(s.render.filepath).exists():
            return
        t = time.perf_counter()
        bpy.ops.render.render(write_still=True)
        print("STUDIO shot", name, round(time.perf_counter() - t, 2), "seconds", flush=True)

    if opt.get("movie"):
        movie = json.loads(Path(opt["movie"]).read_text())
        for k, c in enumerate(movie):
            if k >= opt.get("start", 0) and k < opt.get("end", len(movie)):
                render(str(k).zfill(5), c)
    else:
        for name in opt["views"]:
            render(name, opt.get("cameras", {}).get(name) or data["cameras"][name])

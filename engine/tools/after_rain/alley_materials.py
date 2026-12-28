"""Convert the source PBR channels to Falx StandardLit assets (system Python)."""
from concurrent.futures import ThreadPoolExecutor
from functools import lru_cache
from io import BytesIO
import json
from pathlib import Path
from threading import Lock

import numpy as np
from PIL import Image, ImageFilter

from alley_ground import BAKED
from common import MATERIALS, TEXTURES, WORK, cache_valid, fields, meta, slug, uid, write

_storage = Lock()
LIT = "3ba929fa-e5f7-50bd-a23b-a75b97ac8568"
FLOOR = "floor_01_Main_02"
LAMP = ("security_light", "street_lamp_")
LEAVES = ("grass_", "weed_", "tree_small_02_leaves", "potted_plant_01_leaves", "ph_shed_ivy", "leaves_scatter")
WEATHERED = {"ph_gate_boards", "modular_urban_apartments_facade_building_01", "modular_factory_facade_brick_doors"}


def intermediate(path):
    if not cache_valid(path):
        raise ValueError(f"Missing or damaged cache {path}. Run assemble.py without --reuse-export.")
    return np.load(path, allow_pickle=False)


def read(path, limit):
    if path.endswith(".npy"):
        a = intermediate(Path(path))
        image = Image.fromarray(a if a.shape[-1] > 1 else a[:, :, 0])
    else:
        image = Image.open(path)
        if image.mode.startswith("I"):
            image = Image.fromarray((np.asarray(image, dtype=np.uint16) >> 8).astype(np.uint8))
    image.thumbnail((limit, limit), Image.Resampling.LANCZOS)
    return image


def store(image, name, kind):
    path = TEXTURES / f"{name}.png"
    encoded = BytesIO()
    image.save(encoded, "PNG", compress_level=2)
    # Shared scans may be requested by more than one material in parallel.
    with _storage:
        write(path, encoded.getvalue())
        return meta(path, "texture/" + name, "texture",
                    color_space="srgb" if kind == "color" else "linear", texture_type=kind)


def stem_for(source):
    path = Path(source)
    # Several shop scans are named simply "Diffuse.jpg" or "nor_gl.jpg".
    return slug(path.parent.name + "_" + path.stem if path.stem.lower() in
                {"diffuse", "rough", "metal", "nor_gl", "normal", "color", "roughness"} else path.stem)


@lru_cache(maxsize=None)
def convert(kind, limit, source, other=None):
    image = read(source, limit)
    stem = stem_for(source) + "_" + str(limit)
    if kind == "color":
        result = image.convert("RGB")
        if other:
            alpha = image.getchannel("A") if other == "embedded" else read(other, limit).convert("L")
            alpha = alpha.resize(result.size, Image.Resampling.LANCZOS)
            result.putalpha(alpha)
            stem += "_cutout"
    else:
        result = image.convert("RGB")
    return store(result, stem + "_" + kind, kind)


@lru_cache(maxsize=None)
def orm(limit, rough, metal, packed):
    if packed:
        return convert("masks", limit, packed)
    reference = rough or metal
    ref = read(reference, limit)
    white = Image.new("L", ref.size, 255)

    def channel(source):
        if not source:
            return white
        raw = ref if source == reference else read(source, limit)
        return raw.convert("L").resize(ref.size, Image.Resampling.LANCZOS)

    combined = Image.merge("RGB", (white, channel(rough), channel(metal)))
    key = stem_for(reference) + f"_{limit}_" + ("rm" if metal and rough else "single")
    return store(combined, key, "masks")


def runoff(name, maps, limit):
    """Keep the original scans, lowering roughness along broken vertical drips."""
    source = read(maps["color"], limit).convert("RGB")
    rgb = np.asarray(source, np.float32)
    w, h = source.size
    wood = name == "ph_gate_boards"
    rng = np.random.default_rng(525 if wood else 314 if "doors" in name else 295)

    def field(cols, rows):
        grid = rng.random((rows, cols), dtype=np.float32)
        return np.asarray(Image.fromarray(grid).resize((w, h), Image.Resampling.BICUBIC))

    patch = field(47, 23)
    rivulet = field(w // 4, 18)
    drops = field(w // 2, 73)
    wet = np.clip(.9 * patch + .9 * rivulet + .5 * drops - .695, 0., 1.)
    wet = wet ** 2 * (3. - 2. * wet)
    # These two rectangles are quarter-turned in the source atlases.
    # Rotate only the runoff. Keep wood grain and scan normals aligned
    # with the source UVs and their tangent frame.
    rect = ((.766, .26, 1., .625) if wood else
            (.059, .158, .586, .411) if "doors" in name else None)
    if rect:
        u0, v0, u1, v1 = rect
        rows = slice(round(h * v0), round(h * v1))
        cols = slice(round(w * u0), round(w * u1))
        wet[rows, cols] = wet.T[rows, cols].copy()
    edge = rgb - np.asarray(source.filter(ImageFilter.GaussianBlur(6)), dtype=np.float32)
    if wood:
        # The source sheets are raw plywood. Vary the fibre response and
        # tint the exposed grain towards ochre where the surface is wet.
        fibre = .78 * field(w // 2, 11) + .22 * drops - .5
        rgb = (rgb + .7 * edge + fibre[..., None] * 25.) * [1.24, 1.18, .78]
    else:
        rgb += .36 * edge
    rgb *= (1. - .19 * wet)[..., None]
    if "orm" in maps:
        mr = np.array(read(maps["orm"], limit).convert("RGB"))
    else:
        mr = np.full((h, w, 3), 255, np.uint8)
        mr[:, :, 1] = np.asarray(read(maps["roughness"], limit).convert("L"))
        if "metallic" in maps:
            mr[:, :, 2] = np.asarray(read(maps["metallic"], limit).convert("L"))
    mr[:, :, 1] = np.clip((.87 - .47 * wet) * mr[:, :, 1], 49., 229.).astype(np.uint8)
    key = slug(name) + "_wet"
    return dict(base_color_map=store(Image.fromarray(np.clip(rgb, 0, 255).astype(np.uint8)), key, "color"),
                metallic_roughness_map=store(Image.fromarray(mr), key + "_orm", "masks"))


def autumn(name, maps, limit):
    """Tint selected leaves on the original atlas, preserving the veins and alpha."""
    ivy = name == "ph_shed_ivy"
    image = read(maps["color"], limit)
    rgb = np.asarray(image.convert("RGB"), np.float32)
    h, w = rgb.shape[:2]
    v, u = np.ogrid[:h, :w]
    u, v = u / w, v / h
    if ivy:
        # One small leaf, with the adjacent shoulder yellowing first.
        amber = np.clip((u - .4) * 12., 0., 1.) * np.clip((v - .31) * 4.5, 0., 1.)
        alpha = image.getchannel("A")
    else:
        # Preserve a green midtone between the sun-facing tip clusters.
        amber = np.clip((.33 - u) * 9., 0., 1.) + np.clip((u - .67) * 11., 0., 1.)
        alpha = read(maps["alpha"], limit).convert("L")
    target = rgb[:, :, 1:2] * [1.93, 1.21, .34]
    neutral = rgb * [1.26, 1.26, 1.01]
    pixels = neutral + (target - neutral) * amber[..., None]
    output = Image.fromarray(np.clip(pixels, 0, 255).astype(np.uint8))
    output.putalpha(alpha)
    return store(output, slug(name) + "_autumn", "color")


def aggregate():
    # Two vertical tiles compensate for the street's long, narrow UV chart.
    # Preserve the original GL tangent-space slope and store a centred
    # albedo residual in B. Use it for both diffuse and specular breakup.
    path = WORK / "linear/gravel_stones_nor_gl_4k.npy"
    rgb = np.asarray(read(str(path), 1024), dtype=np.float32)
    gravel = read(str(WORK / "textures/gravel_stones_diff_4k.jpg"), 1024).convert("L")
    value = np.asarray(gravel, dtype=np.float32)
    rgb[:, :, :2] = (rgb[:, :, :2] - 128.) * 1.65 + 128.
    rgb[:, :, 2] = (value - value.mean()) * 3.25 + 128.
    tile = np.tile(np.clip(rgb, 0, 255).astype(np.uint8), (2, 1, 1))
    return store(Image.fromarray(tile), "asphalt_aggregate", "masks")


def asphalt():
    with intermediate(BAKED) as baked:
        color, normal = baked["DIFFUSE"], baked["NORMAL"]
        rough = baked["ROUGHNESS"].astype(np.float32) / 255.
    # The source mixes completely dry gravel and near-perfect puddles.
    # Preserve those masks while retaining a wet sheen between the pools.
    moisture = np.clip((.82 - rough) * 4., 0., 1.)
    # The authored high-frequency detail gets lost under the near-grazing
    # perspective. Vary microfacet response at aggregate and crust scales.
    val = color[:, :, 1].astype(np.float32) / 255.
    crust = np.clip((val - .17) * 5.1, -.45, .65)
    rough = np.clip(.26 + (rough - .57) * .91 + crust * .19 - .11 * moisture, .115, .7)
    mr = np.empty_like(color)
    mr[:, :, 0] = np.clip(175 + val * 225., 135, 255).astype(np.uint8)
    mr[:, :, 1] = (255 * rough + .5).astype(np.uint8)
    mr[:, :, 2] = 0
    maps = dict(base_color_map=store(Image.fromarray(color), "asphalt_base", "color"),
                normal_map=store(Image.fromarray(normal), "asphalt_normal", "normal"),
                metallic_roughness_map=store(Image.fromarray(mr), "asphalt_orm", "masks"),
                detail_map=aggregate())
    params = dict(base_color=[.86, .74, .61, 1.], roughness=1., metallic=0., specular=.36,
                  normal_scale=1.14, detail_params=[5., .52, .56, .17], occlusion_strength=.81)
    keywords = dict(SHADING_MODEL=1, USE_BASE_COLOR_MAP=True, USE_NORMAL_MAP=True, USE_MR_MAP=True,
                    USE_DETAIL_MAP=True, USE_ANISOTROPIC_FILTER=True, AO_SOURCE=1)
    return material(slug(FLOOR), params, keywords, maps, {})


def generate(name, info):
    if name == FLOOR:
        return asphalt()
    key = slug(name)
    maps = info["images"]
    hero = name.startswith(("modular_factory_facade_brick_", "modular_urban_apartments_facade",
                            "Shop_wall", "Shop_floor", "Shop_bench", "Shop_door", "Yard_"))
    autumn_leaf = name in {"ph_shed_ivy", "tree_small_02_leaves"}
    limit = 2048 if hero else 512 if name.startswith(("BG_", "modular_airduct", "grass_")) else 1024
    embedded = name == "ph_shed_ivy"
    mask = embedded or ("alpha" in maps and not name.endswith("_glass"))
    foliage = name.startswith(LEAVES)
    keywords = dict(SHADING_MODEL=5 if foliage else 1)
    params = dict(roughness=float(info["roughness"]), metallic=float(info["metallic"]),
                  base_color=info["color"][:3] + [1.])
    textures, state = {}, {}
    if mask:
        state.update(blend="mask")
        params["alpha_cutoff"] = .32
    if mask or foliage:
        state["cull"] = "none"
        keywords["DOUBLE_SIDED"] = True
    if foliage:
        params["translucency"] = {"tree_small_02_leaves": .27, "ph_shed_ivy": .31}.get(name, .12)
    if name in WEATHERED:
        textures.update(runoff(name, maps, limit))
        keywords.update(USE_BASE_COLOR_MAP=True, USE_MR_MAP=True, USE_ANISOTROPIC_FILTER=True)
        if "orm" in maps:
            keywords["AO_SOURCE"] = 1
        params.update(base_color=[1., 1., 1., 1.], roughness=1.,
                      metallic=1. if "orm" in maps or "metallic" in maps else 0.)
    elif "color" in maps:
        alpha = "embedded" if embedded else maps.get("alpha") if mask else None
        textures["base_color_map"] = (autumn(name, maps, limit) if autumn_leaf else
                                       convert("color", limit, maps["color"], alpha))
        keywords["USE_BASE_COLOR_MAP"] = True
        params["base_color"] = [1., 1., 1., 1.]
    if "normal" in maps:
        textures["normal_map"] = convert("normal", limit, maps["normal"])
        keywords["USE_NORMAL_MAP"] = True
        params["normal_scale"] = info.get("normal_scale", .85)
    if name not in WEATHERED and any(k in maps for k in ("roughness", "metallic", "orm")):
        textures["metallic_roughness_map"] = orm(limit, maps.get("roughness"), maps.get("metallic"), maps.get("orm"))
        keywords["USE_MR_MAP"] = True
        if "orm" in maps:
            keywords["AO_SOURCE"] = 1
        if "orm" in maps or "roughness" in maps:
            params["roughness"] = 1.
        if "orm" in maps or "metallic" in maps:
            params["metallic"] = 1.
    if "emission" in maps:
        textures["emissive_map"] = convert("color", limit, maps["emission"])
        keywords["USE_EMISSIVE_MAP"] = True
    if info.get("strength", 0) > 0 and ("emission" in maps or any(info["emission"][:3])):
        emission = [1., 1., 1., 1.] if "emission" in maps else info["emission"]
        params.update(emissive_factor=emission, emissive_strength=info["strength"])
    if name in {"Shop_headlamp", "Shop_tail_lamp"}:
        params.update(emissive_factor=info["emission"], emissive_strength=0.)
    if info.get("transmission", 0.) > 0:
        keywords.update(USE_TRANSMISSION=True, DOUBLE_SIDED=True)
        state["cull"] = "none"
        params.update(transmission=info["transmission"], metallic=0., ior=info["ior"],
                      optics_params=[.006, 1., 0., 0.], normal_scale=.76)
    if name.startswith("modular_factory_facade_brick_"):
        params.update(base_color=[.8, .76, .74, 1.], roughness=.83)
    if name == "Shop_LanternGlass":
        params.update(base_color=[.72, .81, .87, .31], metallic=0., roughness=.89,
                      emissive_factor=[1., .54, .18, 1.], emissive_strength=.29)
        state.update(blend="blend", depth_write=False)
    if name == "Shop_GarageSign":
        params.update(base_color=[.25, .32, .34, 1.], roughness=.85, normal_scale=.58)
    if name in WEATHERED:
        params.update(roughness=1., normal_scale=1.42 if name == "ph_gate_boards" else 1.12)
    if name == "water_manhole_cover":
        params.update(roughness=.52, normal_scale=1.25)
    if name == "leaves_scatter":
        params.update(base_color=[2.85, 1.94, .96, 1.], roughness=.61)
    if name == "ph_shed_ivy":
        params.update(base_color=[1.75, 1.69, 1.07, 1.], alpha_cutoff=.31)
    if name == "tree_small_02_leaves":
        params.update(base_color=[1.52, 1.34, .81, 1.], alpha_cutoff=.19)
    if name in {"blocking_glass_fake", "paralax_interiors"} or name.endswith(("_windows_glass", "_facade_glass")):
        params.update(base_color=[.13, .2, .25, 1.], roughness=.32, metallic=.18)
    if name.startswith(LAMP) and name.endswith("_glass"):
        # A low-density tinted shell lets the small incandescent filament
        # remain a distinct warm core without filling the whole lantern white.
        params.update(base_color=[.53, .38, .23, .34], roughness=.31, metallic=0.,
                      emissive_factor=[1., .5, .16, 1.], emissive_strength=.95)
        state.update(blend="blend", depth_write=False)
    if name.startswith(LAMP) and name.endswith("_bulb"):
        params.update(emissive_factor=[1., .56, .22, 1.], emissive_strength=16.)
    if name == "Bark":
        params.update(base_color=[.09, .07, .04, 1.], roughness=.85)
    return material(key, params, keywords, textures, state)


def material(key, params, keywords, textures, state):
    asset = uid("material/" + key)
    content = fields(dict(schema_version=2, uid=asset, shader=LIT))
    for block, values in (("render_state", state), ("keywords", keywords), ("textures", textures)):
        if values:
            content += f"\n[{block}]\n" + fields(values)
    content += "\n[params]\n"
    for key_name, value in params.items():
        kind = "vec4" if isinstance(value, list) else "f32"
        encoded = json.dumps(value, allow_nan=False)
        content += f'{key_name} = {{ type = "{kind}", value = {encoded} }}\n'
    write(MATERIALS / (key + ".material.toml"), content)
    return asset


def convert_materials(records):
    TEXTURES.mkdir(parents=True, exist_ok=True)
    if len({slug(name) for name in records}) != len(records):
        raise ValueError("Two material names resolve to the same asset filename")
    with ThreadPoolExecutor(max_workers=4) as workers:
        return dict(zip(records, workers.map(generate, records, records.values())))

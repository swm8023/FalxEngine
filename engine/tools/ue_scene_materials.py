"""Convert UE material-instance parameters and exported textures to Falx Lit.

Runs offline with Pillow and NumPy. The input keys are full object paths so
instances with the same name in different packages remain independently editable.
"""
import json
import re
import uuid
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

import numpy as np
from PIL import Image


def _uid(key):
    return str(uuid.uuid5(uuid.NAMESPACE_URL, "falx:ue:" + key))


def _slug(name):
    return re.sub(r"[^a-zA-Z0-9_-]+", "_", name)[:80].lower()


def _params(info, group):
    return {re.sub(r"\W|_", "", k.lower()): v for k, v in info.get(group, {}).items()}


def _get(params, *names, default=None):
    return next((params[n] for n in names if n in params), default)


def _unit(x):
    return max(0.0, min(1.0, float(x)))


def _tint(info, textured):
    return _get(_params(info, "vectors"), "colortinta", "albedotint", "basecolortint",
                "basecolor", "diffusecolor", default=[1.0 if textured else 0.5] * 3)[:3]


def _texture_sources(info):
    textures = _params(info, "textures")
    # The two standard UE parent families use different parameter names.
    # Named parameters win over filename conventions and detail layers.
    def pick(keys, suffixes):
        match = _get(textures, *keys)
        if match:
            return match
        for key, path in textures.items():
            if path and "detail" not in key and Path(path).stem.lower().endswith(suffixes):
                return path

    return {
        "base": pick(("albedo", "basecolor", "based", "d", "dda", "coloropacity", "coloraao", "diffuse", "diffusemap"),
                     ("_d", "_da", "_albedo", "_basecolor")),
        "normal": pick(("normal", "normalmap", "normalmask", "normalroughness", "basenrh", "basenr", "basen", "n"),
                       ("_n", "_nr", "_nrh", "_nrm", "_normal")),
        "orm": pick(("orm", "mixmap", "arm", "maskmap", "mra", "mrao", "basem"),
                    ("_m", "_orm", "_arm", "_mra")),
        "emissive": pick(("emissive", "emissivemap", "emissivetexture", "e"),
                         ("_e", "_emissive")),
    }


def _normal(image):
    # UE uses DirectX tangent-space normals. glTF uses the opposite green sign.
    # Reconstruct Z because some master materials pack a mask into blue.
    xy = np.asarray(image, dtype=np.float32)[:, :, :2] / 127.5 - 1.0
    xy[:, :, 1] *= -1
    z = np.sqrt(np.maximum(1.0 - (xy * xy).sum(axis=2), 0))
    xyz = np.dstack((xy, z))
    return Image.fromarray(np.rint((xyz + 1) * 127.5).astype(np.uint8))


def _texture(raw, folder, rel, role, adjustment, repeat, high_quality=False):
    source = raw / rel
    if not source.is_file():
        print(f"Missing UE texture: {rel}")
        return None
    key = f"texture/{role}/{rel}/{adjustment}/{repeat}"
    if high_quality:
        key += "/hq"
    uid = _uid(key)
    path = folder / f"{_slug(source.stem)}_{role}_{uid[:8]}.png"
    srgb = role in ("base", "emissive", "stained_glass", "pane")
    size = 512 if srgb else 256
    if re.search(r"floor|wall|ceiling|carpet|painting|painter|fireplace", source.stem, re.I):
        size *= 2
    with Image.open(source) as original:
        image = (original.getchannel("A").convert("RGB") if role == "emission_mask"
                 else original.convert("RGB"))
        if high_quality:
            size = max(original.size) * repeat
        else:
            image.thumbnail((size // repeat, size // repeat), Image.Resampling.LANCZOS)
        if role == "stained_glass":
            # The leaded dome occupies one quadrant of the shared lamp atlas.
            # Keep emission off the metal foot, fabric and the shade's rim.
            w, h = image.size
            y, x = np.ogrid[:h, :w]
            x, y = (x+.5)/w, (y+.5)/h
            r = np.hypot(x-.88, y-.837)
            keep = (r < .325) & (r > .102) & (y > .496) & (x < .977)
            image = Image.fromarray(np.where(keep[:, :, None], np.asarray(image), np.uint8(0)))
        if role == "pane":
            # The normal glass parent stores its opacity variation in mix.B.
            with Image.open(raw / adjustment) as mix:
                alpha = mix.getchannel("B").resize(image.size, Image.Resampling.LANCZOS)
                image.putalpha(alpha.point(lambda x: 43 + .54*x))
        if role == "base" and adjustment:
            # Falx clamps the uniform to one. Bake only the excess UE tint
            # in linear light so brighter variants keep their relative value.
            table = np.arange(256) / 255
            linear = np.where(table <= 0.04045, table / 12.92, ((table + 0.055) / 1.055)**2.4)
            linear = np.minimum(np.outer(adjustment, linear), 1.0)
            srgb_table = np.where(linear <= 0.0031308, linear * 12.92, 1.055 * linear**(1/2.4) - 0.055)
            image = image.point(np.rint(srgb_table * 255).astype(int).ravel().tolist())
        # UE often stores an unrelated mask in alpha. Do not premultiply RGB
        # by that mask during filtering, even when the mask is entirely zero.
        if role == "base" and "A" in original.getbands():
            alpha = original.getchannel("A")
            if alpha.getextrema()[0] < 255:
                image.putalpha(alpha.resize(image.size, Image.Resampling.LANCZOS))
    if role == "normal":
        image = _normal(image)
    elif role == "mra":
        image = Image.merge("RGB", image.split()[::-1])
    if role in ("orm", "mra") and adjustment != (0, 1):
        lo, hi = adjustment
        red, green, blue = image.split()
        green = green.point(lambda x: lo * 255 + x * (hi - lo))
        image = Image.merge("RGB", (red, green, blue))
    if repeat > 1:
        image = Image.fromarray(np.tile(np.asarray(image), (repeat, repeat, 1)))
    image.save(path, compress_level=2)

    # Two independently compressed channels retain slopes better than a
    # single shared line in RGB. Lit reconstructs the missing normal Z.
    suffix = "_srgb" if srgb else ""
    pc = "bc5_rg_unorm" if high_quality and role == "normal" else f"bc7_rgba_unorm{suffix}"
    web = f"rgba8_unorm{suffix}" if high_quality else f"bc3_rgba_unorm{suffix}"
    meta = f"""uid = "{uid}"
importer_version = 1
kind = "texture"

[texture]
color_space = "{'srgb' if srgb else 'linear'}"
generate_mips = true
max_size = {size}

[texture.platforms.android]
format = "astc4x4_unorm{suffix}"
[texture.platforms.pc]
format = "{pc}"
[texture.platforms.web]
format = "{web}"
"""
    Path(str(path)+".meta").write_text(meta, encoding="utf-8")
    return uid


def _material(uid, info, slots, properties=None):
    scalars = _params(info, "scalars")
    vectors = _params(info, "vectors")
    blend = str(info.get("blend", "")).lower()
    family = str(info.get("parent", "")).lower()
    mask = "masked" in blend or "masked" in family
    # Default to the original migration's cutouts. Profiles can opt in to
    # real blending for glass or replace additive billboards with lights.
    transparent = any(term in blend for term in ("translucent", "additive", "modulate"))
    # Use the existing painted glass maps to approximate backlit frosted
    # panes and lamp shades when no custom profile is supplied.
    pane = transparent and "glass_withnormal" in family and bool(slots.get("base"))
    shade = transparent and ("glasswithmatcap" in family or "glasswodistort" in family)
    transparent = transparent and not (shade or pane)
    tint = _tint(info, slots.get("base"))
    emission = [0.0] * 3
    if pane:
        emission = [.30, .34, .39]
    elif slots.get("emissive") or "emissive" in family:
        color = _get(vectors, "emissivecolor", "emissivetint", default=[1, 1, 1])
        strength = _get(scalars, "emissiveintensity", "emissivestrength", default=1.0)
        emission = [max(0.0, c * strength) for c in color[:3]]
    elif shade and slots.get("base"):
        emission = [max(0.0, c) for c in vectors.get("matcapcolor", tint)[:3]]
    elif "edgecolor" in vectors and "edgeintensity" in scalars:
        # Approximate the cloth shader's grazing-angle light with a low fill.
        emission = [c * scalars["edgeintensity"] for c in vectors["edgecolor"][:3]]
    orm = slots.get("orm")
    roughness = _unit(scalars.get("roughness", 1 if orm else 0.65))
    if pane:
        roughness = .33
    elif "edgecolor" in vectors and "horizonfade" in scalars:
        # Retain a narrower specular highlight on the folded silk.
        roughness *= .56
    fields = dict(
        uid=uid,
        base_color=[_unit(c) for c in tint] + [0.0 if transparent else 1.0],
        emissive_factor=emission,
        metallic=_unit(scalars.get("metallic", 1 if orm else 0)),
        roughness=roughness,
        normal_scale=max(0.0, _get(scalars, "normalstrength", "normalscale", "normalintensity", default=1.0)),
        occlusion_strength=_unit(scalars.get("aointensity", 1)),
        alpha_mode="mask" if mask or transparent else "opaque",
        alpha_cutoff=_unit(_get(scalars, "opacitymaskclipvalue", "opacityclip", default=0.333)),
        double_sided=pane or shade or bool(info.get("two_sided")),
        base_color_texture=slots.get("base"),
        normal_texture=slots.get("normal"),
        metallic_roughness_texture=orm,
        occlusion_texture=orm,
        emissive_texture=slots.get("base") if shade or pane else slots.get("emissive"),
    )
    if properties:
        fields.update(properties)
    # TOML tables must follow all top-level material fields.
    def entries(values):
        return "".join(
            f"{k} = {json.dumps(v, allow_nan=False)}\n" for k, v in values.items()
            if v is not None and not isinstance(v, dict)
        )

    return entries(fields) + "".join(
        f"\n[{name}]\n{entries(values)}" for name, values in fields.items() if isinstance(values, dict)
    )


def convert_materials(raw: Path, assets: Path, materials: dict, *, profiles=None) -> dict[str, str]:
    """Write the project's materials and textures. Return UE object path -> material UID."""
    folder = assets / "materials"
    textures = assets / "textures"
    for directory in (folder, textures):
        directory.mkdir(parents=True, exist_ok=True)
    recipes = {}
    for key, info in materials.items():
        slots = recipes[key] = {}
        profile = (profiles or {}).get(key, {})
        # Preserve the legacy export when no runtime UV transform is requested.
        u, v, x, y = _params(info, "vectors").get("uvtransformparms", (1, 1, 0, 0))
        if "glass_withnormal" in info.get("parent", "").lower():
            params = _params(info, "scalars")
            u, v = params.get("repeatu", u), params.get("repeatv", v)
        repeat = int(u) if u == v == int(u) and 1 <= u <= 16 and x == y == 0 else 1
        if "uv_transform" in profile.get("properties", {}):
            repeat = 1
        sources = _texture_sources(info)
        for role, rel in sources.items():
            if not rel:
                continue
            encoding, adjustment = role, None
            if role == "base":
                tint = _tint(info, True)
                if max(tint) > 1:
                    adjustment = tuple(max(v, 1.0) for v in tint)
            if role == "orm":
                if (rel == _get(_params(info, "textures"), "mra", "mrao")
                        or Path(rel).stem.lower().endswith("_mra")):
                    encoding = "mra"
                params = _params(info, "scalars")
                adjustment = (_unit(_get(params, "roughnessmin", "minroughness", default=0)),
                              _unit(_get(params, "roughnessmax", "maxroughness", default=1)))
                adjustment = profile.get("roughness_range", adjustment)
            if role == "base" and profile.get("pane") and sources["orm"]:
                encoding, adjustment = "pane", sources["orm"]
            slots[role] = (rel, encoding, adjustment, repeat, profile.get("high_quality", False))
        if profile.get("stained_glass") and "base" in slots:
            base = slots["base"]
            slots["emissive"] = (base[0], "stained_glass", None, repeat, *base[4:])
        # The ceiling fixture stores its lamp mask in the ORM alpha channel.
        if info["name"] == "MI_Beckland_FlowerShop01a_Light01a" and "orm" in slots:
            slots["emissive"] = (slots["orm"][0], "emission_mask", None, repeat, *slots["orm"][4:])
    # Decode shared sources once per unique output. Bound concurrent full-size
    # images even on a build machine with dozens of cores.
    unique = dict.fromkeys(r for slots in recipes.values() for r in slots.values())
    with ThreadPoolExecutor(max_workers=4) as workers:
        futures = {r: workers.submit(_texture, raw, textures, *r) for r in unique}
    result = {}
    for key, info in materials.items():
        uid = result[key] = _uid("material/" + key)
        slots = {role: futures[r].result() for role, r in recipes[key].items()}
        path = folder / f"{_slug(info['name'])}_{uid[:8]}.material.toml"
        props = (profiles or {}).get(key, {}).get("properties")
        path.write_text(_material(uid, info, slots, props), encoding="utf-8")
    return result

"""Optional macro-surface scans and physical printed pages for the office.

The scan sources are normal external project inputs. Projects assembled without
this directory still use the original UE materials and paper prop.
"""

import math
import shutil
import tomllib
from pathlib import Path

import numpy as np
from PIL import Image
from ue_import_office import fields, uid
from ue_office_mesh import glb
from ue_scene_materials import texture_meta

PAINTINGS = {
    "MI_WYZY_Decoration_painting_01_e": ("promenade", [0.598, 0.68, 0.75]),
    "MI_WYZY_Decoration_painting_01_b": ("atrium", [0.518, 0.611, 0.697]),
}
# Both canvases occupy the lower right corner of the original picture atlas.
# Map the UV extents to one full print, with a narrow filtering guard band.
CANVAS_UV = [3.035, 1.855, -1.325, -0.866]


def paint(path, name, scans):
    key, tint = PAINTINGS[name]
    if not (scans / (key + ".png")).is_file():
        return
    obj = tomllib.loads(path.read_text(encoding="utf8"))
    obj.update(
        base_color_texture=uid("detail/" + key),
        base_color=[*tint, 1.0],
        roughness=0.784,
        clearcoat=0.186,
        coat_roughness=0.356,
        uv_transform=CANVAS_UV,
    )
    if (scans / "wool.png").is_file():
        obj["detail"] = {
            "texture": uid("detail/wool"),
            "tiling": 7.7,
            "albedo": 0.084,
            "normal": 0.048,
            "roughness": -0.062,
        }
    path.write_text(variant_source(obj), encoding="utf8")


def install(assets, folder):
    """Register the source files as regular textures. No in-place changes."""
    for key in (
        "walnut",
        "calf",
        "gazette",
        "orbits",
        "bindings",
        "sciences",
        "humanities",
        "wool",
        "teas",
        "opal",
        "catspaw",
        "correspondence",
        "cordial",
        "kraft",
        "botany",
        "promenade",
        "atrium",
    ):
        source = folder / (key + ".png")
        if key not in {"calf", "walnut", "gazette", "orbits", "bindings"} and not source.is_file():
            continue
        path = assets / "textures" / source.name
        if source.resolve() != path.resolve():
            shutil.copyfile(source, path)
        if key not in ("walnut", "calf", "wool", "catspaw"):
            meta = texture_meta(uid("detail/" + key), srgb=True)
            Path(str(path) + ".meta").write_text(meta, encoding="utf8")
            continue
        # These four height scans are packed into linear detail layers by the cooker.
        with Image.open(source) as scan:
            texture = {
                "color_space": "linear",
                "generate_mips": True,
                "max_size": max(scan.size),
                "detail_from_height": True,
            }
        meta = fields({"uid": uid("detail/" + key), "importer_version": 1, "kind": "texture"})
        meta += "\n[texture]\n" + fields(texture)
        meta += '\n[texture.platforms.android]\nformat = "astc4x4_unorm"\n'
        Path(str(path) + ".meta").write_text(meta, encoding="utf8")


def layer(name):
    """Calibrate frequency in source UV space and the response under glancing light."""
    if name in {"MI_Toy001", "MI_Toy002"}:
        return "wool", 3.9, 0.28, 0.14, -0.085
    if name in {"MI_Carpet001", "MI_Carpet003"}:
        return "wool", 13.0, 0.4, 0.155, -0.08
    if name == "MI_CurtainSet01c":
        return "wool", 6.7, 0.32, 0.112, -0.09
    if name in {"MI_FloorLamp01", "MI_FloorLamp01b", "MI_BlackThoms_FloorLamp02"}:
        return "wool", 3.4, 0.23, 0.085, -0.045
    if name == "MI_Tiengen_Book01a":
        return "calf", 8.0, 0.32, 0.115, -0.095
    if name in {"MI_SM_SingleSofa001b", "MI_BeckLand_TailorShopSofa01a", "MI_Interactor_Leatherbox001"}:
        return "calf", 9.0, 0.38, 0.18, -0.127
    if name == "MI_BlackThorns_DunnOffice_Cabinet004":
        return "walnut", 4.7, 0.74, 0.048, -0.126
    if name in {
        "MI_Coffeeshop_Table",
        "MI_CoffeeTable001",
        "MI_Tiengen_Tablesandchairs04",
        "MI_Silveras_FieldAnnex_SmallTable001",
        "MI_BlackThorns_DunnOffice_Cabinet003",
        "MI_Pirate_School_PotionRoom_CabinetHZ001",
        "MI_OrderClockAnnex_Cabinet001",
        "MI_CommonKitchen_Wood001",
        "MI_CommonKitchen_Wood002",
        "MI_CommonKitchen_Window001",
        "MI_CommonKitchen_Fireplace001",
        "MI_Furniture_Rich_Bookcase001",
    }:
        return "walnut", 4.0, 0.52, 0.092, -0.114
    if name == "MI_Beckland_CraftShop01a_WoodFloor01b":
        return "walnut", 3.0, 0.32, 0.072, -0.065
    return None


def bind(path, name):
    recipe = layer(name)
    if not recipe:
        return
    key, tiling, color, normal, roughness = recipe
    if not (path.parent.parent / "textures" / (key + ".png")).is_file():
        return
    detail = {
        "texture": uid("detail/" + key),
        "tiling": tiling,
        "albedo": color,
        "normal": normal,
        "roughness": roughness,
    }
    with path.open("a", encoding="utf8") as f:
        f.write("\n[detail]\n" + fields(detail))


def variant_source(values):
    """Preserve the shared fine layer in every UV variant."""
    entries = {k: v for k, v in values.items() if not isinstance(v, dict)}
    src = fields(entries)
    for name, table in values.items():
        if isinstance(table, dict):
            src += f"\n[{name}]\n" + fields(table)
    return src


def page_mesh(assets, name, width, height, curl):
    # The desk lies in XZ. Read from its south side. A shallow convex spine,
    # a rolled page tip and a very slight wave avoid coplanar z-fighting.
    rows, columns = 36, 28
    v, u = np.mgrid[0 : 1 : complex(0, rows + 1), 0 : 1 : complex(0, columns + 1)]
    x, z = width * (0.5 - u), height * (0.5 - v)
    y = 0.0016 * np.exp(-abs(u - 0.5) * 23.0) + 0.00067 * (np.sin(v * 11.0 + u * 2.0) + 1.0)
    y += 0.0017 * np.exp(-16.0 * v) + curl * np.exp(-12.0 * (1.0 - v) - 7.0 * u)
    dz, dx = np.gradient(y, -height / rows, -width / columns)
    normal = np.stack([-dx, np.ones_like(x), -dz], axis=-1).reshape((-1, 3))
    normal /= np.linalg.norm(normal, axis=1, keepdims=True)
    index = np.arange(u.size).reshape(u.shape)
    a, b, c, d = [p.flatten() for p in (index[:-1, :-1], index[1:, :-1], index[:-1, 1:], index[1:, 1:])]
    faces = np.stack((a, b, c, c, b, d), axis=1).reshape((-1, 3))
    uv = np.stack([u, v], axis=-1).reshape((-1, 2))
    positions = np.stack([x, y, z], axis=-1).reshape((-1, 3))
    return glb(assets, name, positions, normal, uv, faces, uv1=uv)


def add_prints(scene, assets, scans):
    group = scene.group("University press")
    pages = [
        ("orbits", "Orbits", [-7.031, 0.78112, 4.489], 8.0, 0.296, 0.006, [0.48, 0.47, 0.45, 1.0]),
        ("gazette", "Gazette", [-6.649, 0.78117, 4.481], -6.0, 0.338, 0.012, [0.59, 0.575, 0.54, 1.0]),
    ]
    if (scans / "correspondence.png").is_file():
        pages.append(
            (
                "correspondence",
                "Letter",
                [-9.998, 0.88896, 7.481],
                -4.2,
                0.222,
                0.007,
                [0.64, 0.618, 0.574, 1.0],
            )
        )
    for key, title, pos, yaw, width, curl, tint in pages:
        aspect = 1.5 if key == "correspondence" else 4 / 3
        mesh = page_mesh(assets, title, width, width * aspect, curl)
        mat = uid("print/" + key)
        surface = {
            "uid": mat,
            "base_color": tint,
            "metallic": 0.0,
            "roughness": 0.89,
            "double_sided": True,
            "base_color_texture": uid("detail/" + key),
        }
        (assets / f"materials/{key}.material.toml").write_text(fields(surface), encoding="utf8")
        renderer = {"mesh": mesh, "materials": [mat], "cast_shadow": True, "receive_shadow": True}
        scene.add(title, pos, rot=[0.0, math.radians(yaw), 0.0], parent=group, mesh_renderer=renderer)

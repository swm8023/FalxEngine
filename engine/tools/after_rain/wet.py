"""Generate the shared After the Rain puddle material.

    python -B engine/tools/after_rain/wet.py
    python -B engine/tools/after_rain/wet.py --quality full --at 0.25 0.86 --runoff-at 0.97 0.81

Coordinates are Falx world XZ in metres. Use horizontal, upward-facing
meshes, cast_shadow=False and receive_shadow=True. Give only the main water
level a mesh_renderer.reflection_plane of [0, 1, 0, -local_water_y]. All
other levels use the renderer's SSR / environment fallback. Water meshes
carry clamped depth in UV1 (depth / 15 mm, depth / 40 mm), not a lightmap.
Set shore_response to 0 on preview meshes with no depth channel.
Generate after the asphalt assets to reuse their existing colour map. A
standalone preview without those assets uses a procedural bed instead.
"""
import argparse
import json
import re
import tomllib

from common import ASSETS, fields, uid, write

PUDDLE = uid("material:rain/puddle")
SHADER = uid("shader:wet_puddle")
QUALITY = {"still": 0, "drip": 1, "full": 2}
# The workshop light crosses this point in the low tracking shot.
DRIP_XZ = (0.25, 0.86)
# A second drip near the shop eave catches the light in the establishing view.
RUNOFF_XZ = (0.97, 0.81)


def _check_owner(target):
    """Only regenerate our own material, using Falx's non-nil AssetUid format."""
    if not target.exists():
        return
    try:
        with target.open("rb") as stream:
            existing = tomllib.load(stream).get("uid")
    except (UnicodeDecodeError, tomllib.TOMLDecodeError) as exc:
        raise ValueError(f"Invalid material TOML at {target} ({exc})") from exc
    if existing is None:
        raise ValueError(f"Missing material UID at {target}")
    if (not isinstance(existing, str)
            or not re.fullmatch(r"[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}", existing, re.IGNORECASE)
            or existing == "00000000-0000-0000-0000-000000000000"):
        raise ValueError(f"Invalid material UID at {target}")
    if existing.lower() != PUDDLE:
        raise ValueError(f"Refusing to overwrite material UID {existing} at {target} (expected {PUDDLE})")


def generate(*, assets=ASSETS, quality="full", at=DRIP_XZ, runoff_at=RUNOFF_XZ):
    """Write a Material 2.0 asset and return its stable UID for the assembler."""
    target = assets / "materials/rain/puddle.material.toml"
    x, z = at
    rx, rz = runoff_at
    params = {
        "bed_color": [0.91, 0.98, 1.0, 1.0],
        "roughness": 0.084,
        "wind_slope": 0.0035,
        "capillary_slope": 0.022,
        "shore_response": 1.0,
        "radius": 0.19,
        "speed": 0.29,
        "wavelength": 0.041,
        "drop_slope": 0.078,
        "spacing": 0.78,
        "interval": 4.8,
        "drip": [float(x), float(z), 2.45, 0.024],
        "runoff": [float(rx), float(rz), 2.8, 0.048],
    }
    keywords = dict(RIPPLE_QUALITY=QUALITY[quality])
    road = assets / "materials/alley/floor_01_main_02.material.toml"
    asphalt = assets / "textures/alley/asphalt_base.png"
    if road.is_file() and asphalt.is_file():
        surface = tomllib.loads(road.read_text(encoding="utf8"))
        if surface.get("textures", {}).get("base_color_map") == uid("texture/asphalt_base"):
            params["bed_color"] = surface["params"]["base_color"]["value"]
            keywords["USE_BED_MAP"] = True
    text = fields(dict(schema_version=2, uid=PUDDLE, shader=SHADER))
    text += "\n[keywords]\n" + fields(keywords)
    if keywords.get("USE_BED_MAP"):
        text += "\n[textures]\n" + fields(dict(bed_map=uid("texture/asphalt_base")))
    text += "\n[params]\n"
    for name, value in params.items():
        kind = "vec4" if isinstance(value, list) else "f32"
        encoded = json.dumps(value, allow_nan=False)
        text += f'{name} = {{ type = "{kind}", value = {encoded} }}\n'
    text += "\n[render_state]\n" + fields(dict(blend="blend", cull="back", depth_write=False))
    _check_owner(target)
    write(target, text)
    return PUDDLE


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--quality", choices=QUALITY, default="full")
    parser.add_argument("--at", type=float, nargs=2, metavar=("X", "Z"), default=DRIP_XZ)
    parser.add_argument("--runoff-at", type=float, nargs=2, metavar=("X", "Z"), default=RUNOFF_XZ)
    args = parser.parse_args()
    print(generate(quality=args.quality, at=args.at, runoff_at=args.runoff_at))

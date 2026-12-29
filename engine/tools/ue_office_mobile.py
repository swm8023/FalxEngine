"""Prepare a fresh, standalone College Office project for Android export.

Use the original UVs, baked lightmaps and environment probe. Avoid extra camera
passes for planar reflections and lens refraction on mobile. Keep the main
project and its editor render settings intact.
"""
import argparse
from pathlib import Path
import re
import shutil
import tomllib
from ecs_scene import encode

PROJECT = Path(__file__).resolve().parents[2] / "examples/college-office"
BUILTIN_LIT_UID = "3ba929fa-e5f7-50bd-a23b-a75b97ac8568"


def _rewrite_mobile_material(text: str, shader_uid: str) -> str:
    data = tomllib.loads(text)
    existing_shader = data.get("shader")
    if existing_shader is not None and existing_shader != BUILTIN_LIT_UID:
        return text

    is_transmissive = bool(data.get("keywords", {}).get("USE_TRANSMISSION"))
    if existing_shader == BUILTIN_LIT_UID:
        text = re.sub(
            r'(?m)^shader\s*=\s*"[^"]*"',
            f'shader = "{shader_uid}"',
            text,
            count=1,
        )
    else:
        text = f'shader = "{shader_uid}"\n' + text

    # Strip StandardLit-only keywords not declared by office.wesl (coat folds via coat_weight).
    text = re.sub(r"(?m)^SHADING_MODEL\s*=\s*[^\r\n]+\r?\n?", "", text)
    text = re.sub(r"(?m)^USE_TRANSMISSION\s*=\s*[^\r\n]+\r?\n?", "", text)

    if is_transmissive:
        # Mobile profile renders transmissive glass as lightweight alpha-blended surface
        # without an extra opaque snapshot / lens refraction pass.
        if "base_color" in data.get("params", {}):
            text = re.sub(
                r'(?m)^(base_color\s*=\s*\{\s*type\s*=\s*"vec4"\s*,\s*value\s*=\s*\[[^,\]]+,[^,\]]+,[^,\]]+,\s*)[^\]\s]+(\s*\]\s*\})',
                r"\g<1>0.16\2",
                text,
            )
        elif re.search(r"(?m)^\[params\]\r?$", text):
            text = re.sub(
                r"(?m)^(\[params\]\r?\n)",
                r'\1base_color = { type = "vec4", value = [1.0, 1.0, 1.0, 0.16] }\n',
                text,
                count=1,
            )
        else:
            text = text.rstrip() + '\n\n[params]\nbase_color = { type = "vec4", value = [1.0, 1.0, 1.0, 0.16] }\n'
        text = re.sub(r"(?m)^(?:transmission|optics_params|ior)\s*=\s*[^\r\n]+\r?\n?", "", text)
    return text


def _rewrite_android_texture_meta(text_meta: str, size: int) -> str:
    text_meta = re.sub(r"(?ms)^\[texture\.platforms\.android\].*?(?=^\[|\Z)", "", text_meta)
    text_meta = re.sub(
        r"(?ms)(^\[texture\.platforms\]\r?\n.*?)(?=^\[|\Z)",
        lambda m: re.sub(r"(?m)^android\s*=\s*[^\r\n]+\r?\n?", "", m.group(1)),
        text_meta,
    )
    return (
        text_meta.rstrip()
        + '\n\n[texture.platforms.android]\nformat = "rgba8_unorm"\n'
        + f"max_size = {size}\n"
    )


def prepare(source, output):
    source, output = source.resolve(), output.resolve()
    if output.is_relative_to(source):
        raise ValueError("Choose an output directory outside the original office project")
    if output.exists():
        raise FileExistsError(f"Choose a fresh output directory: {output}")
    shader = source / "mobile/office.shader.toml"
    shader_uid = tomllib.loads(shader.read_text(encoding="utf8"))["uid"]
    scene = Path("assets/scenes/main.scene.toml")
    text = (source / scene).read_text(encoding="utf8")
    document = tomllib.loads(text)
    if (document.get("format"), document.get("kind"), document.get("version")) != ("falx.ecs", "scene", 2):
        raise ValueError("Expected a falx.ecs v2 scene")
    if not any({"falx.mesh_renderer", "falx.lightmap"} <= row["components"].keys() for row in document["entities"]):
        raise ValueError("This mobile material requires the lightmapped College Office scene")
    for row in document["entities"]:
        components = row["components"]
        components.pop("falx.planar_reflection", None)
        renderer = components.get("falx.mesh_renderer")
        if renderer:
            if not (source / f"assets/meshes/{renderer['mesh']}.mesh.toml").is_file():
                raise ValueError(f"Missing model definition for {renderer['mesh']}")
        light = components.get("falx.light")
        if light is not None and light["kind"] != "directional":
            light["cast_shadow"] = False
    mobile_scene = encode(document)

    output.mkdir(parents=True)
    shutil.copy2(source / "project.toml", output)
    for folder in ("gameplay", "assets"):
        shutil.copytree(source / folder, output / folder)
    for file in (shader, shader.with_name("office.wesl")):
        shutil.copy2(file, output / "assets")

    for path in (output / "assets/materials").rglob("*.material.toml"):
        material = path.read_text(encoding="utf8")
        updated = _rewrite_mobile_material(material, shader_uid)
        if updated != material:
            path.write_text(updated, encoding="utf8")
    # Use ordinary RGBA8 with bounded mip chains for this mobile profile.
    for path in (output / "assets").rglob("*.meta"):
        text_meta = path.read_text(encoding="utf8")
        texture = tomllib.loads(text_meta).get("texture")
        if texture is None:
            continue
        size = {"lightmap": 2048, "color": 1024}.get(texture["texture_type"], 512)
        path.write_text(_rewrite_android_texture_meta(text_meta, size), encoding="utf8")
    (output / scene).write_text(mobile_scene, encoding="utf8")
    (output / "settings").mkdir()
    (output / "settings/render.toml").write_text(
        'lighting_path = "forward"\nshadow_map_size = 2048\nmax_lights = 32\n', encoding="utf8"
    )


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--source", type=Path, default=PROJECT)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    prepare(args.source, args.output)

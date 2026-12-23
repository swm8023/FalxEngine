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
    if (document.get("format"), document.get("kind"), document.get("version")) != ("falx.ecs", "scene", 1):
        raise ValueError("Expected a falx.ecs v1 scene")
    if not any("lightmap" in row["components"].get("falx.mesh_renderer", {}) for row in document["entities"]):
        raise ValueError("This mobile material requires the lightmapped College Office scene")

    output.mkdir(parents=True)
    shutil.copy2(source / "project.toml", output)
    for folder in ("gameplay", "assets"):
        shutil.copytree(source / folder, output / folder)
    for file in (shader, shader.with_name("office.wesl")):
        shutil.copy2(file, output / "assets")

    for path in (output / "assets/materials").rglob("*.material.toml"):
        material = path.read_text(encoding="utf8")
        if "shader" in tomllib.loads(material):
            continue
        if "[transmission]" in material:
            material = re.sub(r"(?m)^(base_color = \[.*,) [0-9.]+\]", r"\1 0.16]", material)
        material = re.sub(r"(?ms)^\[transmission\].*?(?=^\[|\Z)", "", material)
        path.write_text(f'shader = "{shader_uid}"\n' + material, encoding="utf8")
    # Use ordinary RGBA8 with bounded mip chains for this mobile profile.
    for path in (output / "assets").rglob("*.meta"):
        text_meta = path.read_text(encoding="utf8")
        texture = tomllib.loads(text_meta).get("texture")
        if texture is None:
            continue
        size = {"lightmap": 2048, "color": 1024}.get(texture["texture_type"], 512)
        text_meta = re.sub(r"(?ms)^\[texture\.platforms\.android\].*?(?=^\[|\Z)", "", text_meta)
        path.write_text(text_meta + '\n[texture.platforms.android]\nformat = "rgba8_unorm"\n'
                        + f"max_size = {size}\n", encoding="utf8")
    for row in document["entities"]:
        components = row["components"]
        components.get("falx.mesh_renderer", {}).pop("reflection_plane", None)
        light = components.get("falx.light")
        if light is not None and light["kind"] != "directional":
            light["cast_shadow"] = False
    (output / scene).write_text(encode(document), encoding="utf8")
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

"""Build the local After the Rain project from Poly Haven's Hidden Alley.

Run with Python 3.11+, numpy, Pillow, requests and Blender 5.3 on PATH:
    python -B engine/tools/after_rain/assemble.py
For a complete build with baked indirect light, reflections and lightmaps:
    python -B engine/tools/after_rain/assemble.py --bake-probes --bake-lightmaps
Use --sources-only --offline to verify and import existing pinned sources.
Only originals persist in the project's .falx/after-rain/sources directory.
Intermediate geometry and reports live under build/verification/after-rain/alley.
"""
import argparse
import json
import math
import os
from pathlib import Path, PureWindowsPath
import shutil
import subprocess
import sys
import tomllib
from urllib.error import HTTPError, URLError
from urllib.request import Request, urlopen
from zipfile import ZipFile
from zlib import crc32

import numpy as np

from common import (ARCHIVE_SHA256, ASSETS, MODELS, BLEND, EXPORT, IBL_STRENGTH, PROJECT,
                    STREET, TOOLS, WORK, atomic_output, meta, uid, write)
from common_bake import exported_inputs, probe_mode
from alley_check import check
from alley_ground import LEVEL, puddle_mesh
from alley_materials import convert_materials
from lightmap import invalidate as invalidate_maps, load_lightmaps
import source_cache
import wet
from wet_far import far_puddles

sys.path.insert(1, str(TOOLS))
from ecs_scene import office_scene
from ue_office_mesh import write_mesh

ORIGIN = "https://dl.polyhaven.org/file/ph-assets/Scenes/hidden_alley.zip"
MATERIAL_IDS = WORK / "materials.json"
SCENE = ASSETS / "scenes/main.scene.toml"


def download(archive, partial):
    """Resume interrupted transfers, accepting only the known complete file."""
    print(f"Downloading {ORIGIN} (~1.5 GB)", flush=True)
    for attempt in range(3):
        offset = partial.stat().st_size if partial.is_file() else 0
        headers = {"User-Agent": "Falx/AfterTheRain"}
        if offset:
            headers["Range"] = f"bytes={offset}-"
        try:
            with urlopen(Request(ORIGIN, headers=headers), timeout=90) as response:
                resume = (offset and response.status == 206 and
                          response.headers.get("Content-Range", "").startswith(f"bytes {offset}-"))
                with source_cache.checked(partial).open("ab" if resume else "wb") as target:
                    shutil.copyfileobj(response, target, 2 ** 20)
        except HTTPError as exc:
            if exc.code != 416:
                raise
        except (URLError, TimeoutError, ConnectionError):
            if attempt == 2:
                raise
            continue
        try:
            source_cache.publish(partial, archive, ARCHIVE_SHA256)
            return
        except source_cache.ChecksumMismatch:
            if partial.stat().st_size >= 1_505_326_815 or attempt == 2:
                raise


def matches_member(path, info):
    if not path.is_file() or path.stat().st_size != info.file_size:
        return False
    crc = 0
    with path.open("rb") as stream:
        while chunk := stream.read(2 ** 20):
            crc = crc32(chunk, crc)
    return crc == info.CRC


def source_archive(offline):
    archive = source_cache.SOURCES / "alley/hidden_alley.zip"
    if not source_cache.available(archive, WORK / archive.name, ARCHIVE_SHA256, offline=offline):
        with source_cache.staging_file() as partial:
            download(archive, partial)
    return archive


def source(offline):
    """Pin the exact upstream archive before decompressing any bytes."""
    archive = source_archive(offline)
    source_cache.checked(WORK, directory=True).mkdir(exist_ok=True, parents=True)
    with ZipFile(archive) as z:
        seen = set()
        for item in z.infolist():
            path = PureWindowsPath(item.filename)
            if item.filename == "textures/" and item.is_dir():
                continue
            target = WORK / path.as_posix()
            if (path.is_absolute() or path.drive or ".." in path.parts or ":" in item.filename
                    or not target.resolve().is_relative_to(WORK.resolve())
                    or target in seen or not (target == BLEND or target.parent == WORK / "textures"
                                              and target.suffix.lower() in {".jpg", ".png", ".exr", ".hdr"})):
                raise ValueError(f"Unsafe asset path {item.filename!r}")
            seen.add(target)
            source_cache.checked(target)
            if matches_member(target, item):
                continue
            with atomic_output(target) as dest, z.open(item) as src:
                shutil.copyfileobj(src, dest, 2 ** 20)
    if not BLEND.is_file():
        raise FileNotFoundError(BLEND)


def environment():
    # Diffuse overcast dusk illumination only. A separate directional light
    # supplies the shadow-casting key and is deliberately absent from the sky.
    h, w = 256, 512
    theta = ((np.arange(h) + .5) / h * math.pi)[:, None]
    phi = ((np.arange(w) + .5) / w - .5) * math.tau
    y = np.cos(theta)
    haze = np.exp(-np.abs(y) * 2.8)
    clouds = (.82 + .09 * np.sin(7 * phi + y * 17.) + .09 * np.cos(11 * phi - y * 28.))
    sky = [.23, .36, .62] + haze[..., None] * [.35, .42, .52] * clouds[..., None]
    ground = [.035, .05, .07] + np.exp(np.minimum(y, 0.) * 12.)[..., None] * [.19, .23, .28]
    horizon = np.clip(.5 + y * 8., 0., 1.)[..., None]
    rgb = ground * (1 - horizon) + sky * horizon
    _, exp = np.frexp(rgb.max(axis=-1, keepdims=True))
    rgbe = np.concatenate((np.ldexp(rgb, 8 - exp), exp + 128), axis=2).astype(np.uint8)
    header = f"#?RADIANCE\nFORMAT=32-bit_rle_rgbe\n\n-Y {h} +X {w}\n".encode("ascii")
    write(STREET, header + rgbe.tobytes())
    return meta(STREET, "street", "hdri", skybox_size=128, irradiance_size=32,
                prefilter_size=128, brdf_lut_size=128)


def water():
    def store(key, geometry):
        stage = WORK / "water.glb"
        write_mesh(stage, [geometry])
        output = MODELS / f"{key}.glb"
        write(output, stage.read_bytes())
        return meta(output, "mesh/" + key, "model", scale=1., generate_tangents=True)

    with np.load(WORK / "ground.npz") as road:
        position, index = road["position"], road["index"]
        yield "puddles", LEVEL, store("puddles", puddle_mesh(position, index))
        for i, (level, geometry) in enumerate(far_puddles(position, index)):
            key = f"puddles_far_{i}"
            yield key, float(level), store(key, geometry)


def prepare_lighting(fresh):
    from irradiance import invalidate as invalidate_probes

    key = exported_inputs(fresh=fresh)
    invalidate_probes(key)
    return key, probe_mode(key)


def build_scene(data, materials, ibl, args, lighting_key, dual):
    scene, ids = [], {}

    def add(name, key=None, **components):
        number = len(scene) + 1
        scene.append(dict(id=number, name=name, **components))
        if key:
            if key in ids:
                raise ValueError(f"Duplicate entity key {key}")
            ids[key] = number
        return number

    cam = dict(data["camera"])
    if data["shop"]:
        cam.update(eye=[-.88, 1.28, 4.62], look_at=[2.34, .70, -10.40], fov_y=.818)
    add("Alley • 24 mm", "camera", position=cam["eye"], camera=cam)
    add("Blue hour", environment=dict(ibl=ibl, ambient_color=[.68, .82, 1.],
                                      ambient_intensity=.035, skybox_intensity=1.,
                                      ibl_intensity=data.get("ibl_strength", IBL_STRENGTH)))
    lights = add("Street lights")
    for lamp in data["lights"]:
        # The director stores the lit power on its binding, then switches
        # the bike off. Keep the export untouched for the post-bake pass.
        row = dict(lamp, light=dict(lamp["light"], baked_diffuse=0.))
        add(**row, parent=lights)
    static = add("Hidden Alley")
    interactive = add("Workshop") if data["shop"] else None
    maps = load_lightmaps(data["meshes"], fingerprint=lighting_key, dual_state=dual)
    for record in data["meshes"]:
        mat = [materials[m] for m in record["materials"]]
        key = record["name"] if record["dynamic"] else None
        glass = all(m.endswith(("_glass", "_bulb", "_RainGlass", "LanternGlass", "LanternCore", "SillDiffuser")) for m in record["materials"])
        renderer = dict(mesh=record["mesh"], draw_materials=mat, cast_shadow=not glass, receive_shadow=True)
        components = dict(record["dynamic"] or {})
        if not key and record["name"] in maps:
            components["lightmap"] = maps[record["name"]]
        add(record["name"], key, parent=interactive if key else static, mesh_renderer=renderer, **components)
    surface = wet.generate(quality=args.ripples)
    for key, level, mesh in water():
        renderer = dict(mesh=mesh, draw_materials=[surface], cast_shadow=False, receive_shadow=True)
        components = dict(mesh_renderer=renderer)
        # Only the near pool receives a mirrored view. Small pools use SSR.
        if key == "puddles":
            components["planar_reflection"] = dict(plane=[0., 1., 0., 0.])
        add("Rain pools" if key == "puddles" else key, key, position=[0., level, 0.],
            parent=static, **components)
    if not args.alley_only:
        import director
        director.install(scene, ids)
    result = office_scene(PROJECT, uid("main"), "After the Rain", scene)
    parsed = tomllib.loads(result)
    if parsed["uid"] != tomllib.loads((PROJECT / "project.toml").read_text(encoding="utf8"))["entry_scene"]:
        raise ValueError("Scene UID does not match project.toml")
    write(SCENE, result)
    write(WORK / "entities.json", json.dumps(ids, indent=2))
    print(f"Wrote {SCENE} ({len(scene)} entities, {len(materials)} materials)", flush=True)


def main():
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--blender", default=os.environ.get("BLENDER", "blender"), help="Path to Blender 5.3")
    ap.add_argument("--threads", type=int, default=0, help="Blender shading threads, 0 uses all available cores")
    ap.add_argument("--offline", action="store_true", help="Verify local source files without downloading")
    ap.add_argument("--alley-only", action="store_true", help="Only convert the original alley")
    ap.add_argument("--no-courtyard", action="store_true", help="Skip the courtyard set")
    ap.add_argument("--no-shop", action="store_true", help="Skip the workshop")
    ap.add_argument("--ripples", choices=wet.QUALITY, default="full")
    ap.add_argument("--bake-probes", action="store_true", help="Bake indirect light and local reflections")
    ap.add_argument("--bake-lightmaps", action="store_true", help="Bake and bind static lightmap pages")
    ap.add_argument("--single-state", action="store_true",
                    help="Bake only the lit workshop, without the shop-off state")
    ap.add_argument("--device", "--probe-device", choices=("CPU", "OPTIX"), default="CPU",
                    help="Cycles device for probes and lightmaps")
    ap.add_argument("--probe-quality", choices=("preview", "final"), default="final")
    stage = ap.add_mutually_exclusive_group()
    stage.add_argument("--sources-only", action="store_true",
                       help="Cache and verify originals without extracting, running Blender or writing scene assets")
    stage.add_argument("--reuse-export", action="store_true", help="Reuse evaluated Blender geometry")
    stage.add_argument("--scene-only", action="store_true", help="Reuse geometry and converted PBR maps")
    args = ap.parse_args()
    if args.threads < 0:
        ap.error("--threads must be zero or positive")
    if args.sources_only:
        if args.bake_probes or args.bake_lightmaps:
            ap.error("--sources-only cannot be combined with baking")
        source_archive(args.offline)
        if not (args.no_shop or args.alley_only):
            from shop_assets import fetch_all
            fetch_all(offline=args.offline)
        print(f"Verified sources in {source_cache.SOURCES}")
        return
    # All subprocesses run in WORK, so resolve explicit paths before changing
    # directories. Leave a bare command name to the system's PATH lookup.
    if os.path.dirname(args.blender):
        args.blender = str(Path(args.blender).expanduser().resolve())
    fresh = not (args.reuse_export or args.scene_only)
    ibl = environment() if fresh else uid("street")
    if fresh:
        source(args.offline)
        command = [args.blender, "--background", "--factory-startup", "-noaudio", "--disable-autoexec",
                   str(BLEND), "-t", str(args.threads), "--python-exit-code", "2",
                   "--python", str(Path(__file__).resolve().with_name("alley.py")), "--"]
        cache = WORK / "optix"
        cache.mkdir(exist_ok=True)
        env = dict(os.environ, OPTIX_CACHE_PATH=str(cache), PYTHONDONTWRITEBYTECODE="1")
        if not (args.no_shop or args.alley_only):
            builder = Path(__file__).resolve().with_name("shop_assets.py")
            flags = ["--offline"] if args.offline else []
            subprocess.run([sys.executable, "-B", str(builder), *flags], cwd=WORK, check=True,
                           env=dict(env, BLENDER=args.blender))
            command.append("--shop")
        if not (args.no_courtyard or args.alley_only):
            command.append("--courtyard")
        subprocess.run(command, check=True, cwd=WORK, env=env)
    lighting_key, dual = prepare_lighting(fresh)
    data = json.loads(EXPORT.read_text(encoding="utf8"))
    single_state = args.single_state or not data["shop"]
    if args.bake_lightmaps and not args.bake_probes and dual is not None:
        if dual and single_state:
            ap.error("The current probes use two states. Add --bake-probes to switch both to --single-state.")
        single_state = not dual
    if dual is None and args.bake_lightmaps:
        dual = not single_state
    if args.scene_only:
        materials = json.loads(MATERIAL_IDS.read_text(encoding="utf8"))
    else:
        materials = convert_materials(data["materials"])
        write(MATERIAL_IDS, json.dumps(materials, indent=2))
    def publish(mode):
        invalidate_maps(lighting_key, dual_state=mode)
        build_scene(data, materials, ibl, args, lighting_key, mode)

    publish(dual)
    if not args.scene_only:
        check(retire=True)
    if args.bake_probes:
        from irradiance import bake
        bake(blender=args.blender, device=args.device, quality=args.probe_quality,
             threads=args.threads or 8, single_state=single_state)
        # Commit the new probe gain and remove incompatible pages immediately.
        # A subsequent lightmap bake can be lengthy or interrupted.
        if exported_inputs() != lighting_key or probe_mode(lighting_key) != (not single_state):
            raise RuntimeError("New probes do not match the current scene and requested lighting states")
        dual = not single_state
        publish(dual)
        check(deep=False)
    if args.bake_lightmaps:
        script = Path(__file__).resolve().with_name("lightmap.py")
        command = [sys.executable, "-B", str(script), "--blender", args.blender,
                   "--device", args.device, "--threads", str(args.threads or 4)]
        if not single_state:
            command.append("--dual-state")
        subprocess.run(command, check=True, cwd=WORK)
        if exported_inputs() != lighting_key:
            raise RuntimeError("Scene inputs changed while baking. Rebuild the scene.")
        publish(dual)
        check(deep=False, require_baked=args.bake_probes)


if __name__ == "__main__":
    main()

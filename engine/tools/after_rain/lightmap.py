"""Bake After the Rain after assemble.py has exported the complete scene.

    python -B engine/tools/after_rain/lightmap.py --preview --threads 3
    python -B engine/tools/after_rain/lightmap.py --device OPTIX --threads 6
    python -B engine/tools/after_rain/lightmap.py --preview --single-state
    python -B engine/tools/after_rain/assemble.py --scene-only

Follow the installed probes. Without probes, use the lit state unless --dual-state
is supplied. A preview can test either mode without replacing any assets.
The preview and intermediate passes stay in build/verification/after-rain/lightmap.
Only finished linear RGBA textures, sidecars and the receiver index are published.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import struct
import subprocess
import tempfile
import tomllib

from PIL import Image

from common import EXPORT, MODELS, STREET, TEXTURES, WORK, atomic_output, fields, uid

CACHE = WORK.parent / "lightmap"
INPUT = CACHE / "input"
OUTPUT = TEXTURES / "lightmaps"
INDEX = "lightmaps.json"
IDENTITY = [1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1.]


def digest(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def probe_gain():
    """Single and dual probe files share a linear gain after three origin floats."""
    from irradiance import DEFAULT_GAIN, VOLUME
    if not VOLUME.is_file():
        return DEFAULT_GAIN
    with VOLUME.open("rb") as file:
        header = file.read(24)
    if len(header) != 24:
        raise ValueError(f"Incomplete probe volume {VOLUME}")
    magic, _, _, _, gain = struct.unpack("<8s4f", header)
    if magic not in {b"FLXIRR01", b"FLXIRR02"} or not 0 <= gain <= 256:
        raise ValueError(f"Invalid probe volume {VOLUME}")
    return gain


def read_index(path):
    if not path.exists():
        return dict(version=1, pages={})
    if path.resolve() != path.absolute():
        raise ValueError(f"Unexpected lightmap index path {path}")
    data = json.loads(path.read_text(encoding="utf8"))
    if data["version"] != 1 or not isinstance(data["pages"], dict):
        raise ValueError(f"Unsupported lightmap index {path}")
    return data


def matches(entry, fingerprint, dual_state):
    return ((fingerprint is None or fingerprint == entry.get("fingerprint"))
            and (dual_state is None or entry.get("dual_state", False) is dual_state))


def owned_sidecar(meta, page):
    if not meta.is_file() or meta.resolve() != meta.absolute():
        return False
    settings = tomllib.loads(meta.read_text(encoding="utf8"))
    return (settings.get("uid") == uid("lightmap/" + page) and settings.get("kind") == "texture"
            and settings.get("texture", {}).get("texture_type") == "lightmap")


def invalidate(fingerprint, *, dual_state=None):
    """Retire only this generator's unchanged files for a stale lighting rig."""
    from lightmap_atlas import PAGES
    index = OUTPUT / INDEX
    manifest = read_index(index)
    pages = manifest["pages"]
    stale = [page for page in PAGES if page in pages and not matches(pages[page], fingerprint, dual_state)]
    if not stale:
        return
    previous = CACHE / "previous"
    if previous.resolve() != previous.absolute():
        raise ValueError(f"Unexpected lightmap archive {previous}")
    previous.mkdir(parents=True, exist_ok=True)
    archive = Path(tempfile.mkdtemp(prefix="lightmaps-", dir=previous))
    shutil.copy2(index, archive / INDEX)
    for page in stale:
        entry = pages.pop(page)
        image = OUTPUT / (page + ".png")
        meta = image.with_suffix(".png.meta")
        if (not image.is_file() or image.resolve() != image.absolute() or not owned_sidecar(meta, page)
                or digest(image) != entry.get("sha256")):
            continue
        for path in (image, meta):
            path.replace(archive / path.name)
    # An archived file can inherit a private ACL from mkdtemp on Windows.
    with atomic_output(index) as draft:
        draft.write((json.dumps(manifest, indent=2, allow_nan=False) + "\n").encode("utf8"))
    print(f"Retired stale lightmaps {', '.join(stale)} to {archive}", flush=True)


def load_lightmaps(meshes, *, folder=OUTPUT, models=MODELS, fingerprint=None, dual_state=None):
    """Return name -> falx.mesh_renderer.lightmap. Never reuse stale UV1."""
    from common_bake import fingerprint as current_fingerprint
    from lightmap_atlas import PAGES
    manifest = read_index(folder / INDEX)
    if not manifest["pages"]:
        return {}
    if fingerprint is None:
        # The assembler supplies a verified key, including for an asset-only
        # checkout. Standalone users must also account for lights and blockers.
        try:
            fingerprint = current_fingerprint()
        except FileNotFoundError:
            print("Cannot verify lightmap inputs. Falling back to probes.")
            return {}
    static = {m["name"] for m in meshes if not m["dynamic"]}
    gain = probe_gain()
    if gain == 0:
        return {}
    result = {}
    for page, entry in manifest["pages"].items():
        if page not in PAGES or not matches(entry, fingerprint, dual_state):
            continue
        image = folder / f"{page}.png"
        meta = image.with_suffix(".png.meta")
        if not (image.is_file() and meta.is_file()) or digest(image) != entry["sha256"]:
            print(f"Missing or changed {image.name}. Falling back to probes.")
            continue
        settings = tomllib.loads(meta.read_text(encoding="utf8"))
        texture = settings["texture"]
        if (settings["uid"] != uid("lightmap/" + page) or texture["texture_type"] != "lightmap"
                or texture["color_space"] != "linear" or texture["generate_mips"]):
            raise ValueError(f"Incorrect lightmap sidecar {meta}")
        check_image(image, entry)
        for name, chart in entry["receivers"].items():
            if name not in static:
                continue
            path = models / f"{name}.glb"
            if not path.is_file() or digest(path) != chart["sha256"]:
                print(f"{name} geometry changed. Falling back to probes until rebaked.")
                continue
            u, v, x, y = chart["uv_transform"]
            scale = chart["scale"] * gain
            if (name in result or not (0 < scale <= 65504 and u > 0 and v > 0
                                       and 0 <= x <= 1 - u and 0 <= y <= 1 - v)):
                raise ValueError(f"Invalid lightmap entry for {name}")
            # All static positions are already in Falx world coordinates.
            result[name] = dict(texture=settings["uid"], uv_transform=[u, v, x, y],
                                scale=scale, baked_model=IDENTITY.copy())
            if entry.get("dual_state"):
                result[name]["dual_state"] = True
    return result


def _stamp(path):
    stat = path.stat()
    return stat.st_size, stat.st_mtime_ns


def snapshot():
    """Freeze the export and external image dependencies before Cycles starts."""
    blend, rig = WORK / "after_rain.blend", WORK / "lights.json"
    files = {p: INPUT / p.name for p in (blend, EXPORT, rig, STREET)}
    data = json.loads(EXPORT.read_text(encoding="utf8"))
    for m in data["meshes"]:
        if not m["dynamic"]:
            file = MODELS / (m["name"] + ".glb")
            files[file] = INPUT / "models" / file.name
    # save_reference keeps absolute paths, including the shop scans. Copy
    # only the generators' image directories, never their render previews.
    for relative in ("alley/textures", "shop/pbr", "yard", "yard/pbr", "yard/maps"):
        for p in (WORK.parent / relative).glob("yard_*" if relative == "yard" else "*"):
            if p.suffix.lower() in {".png", ".jpg", ".jpeg", ".exr", ".hdr"} and p.is_file():
                files[p] = INPUT / relative / p.name
    before = {p: _stamp(p) for p in files}
    for path, dest in files.items():
        if dest.exists() and _stamp(dest) == before[path]:
            continue
        dest.parent.mkdir(parents=True, exist_ok=True)
        temp = dest.with_name(dest.name + ".part")
        shutil.copy2(path, temp)
        if path.suffix.lower() == ".png":
            with Image.open(temp) as img:
                img.verify()
        temp.replace(dest)
    if (any(before[p] != _stamp(p) for p in files)
            or json.loads((INPUT / EXPORT.name).read_text(encoding="utf8")) != data):
        raise RuntimeError("Alley export changed during snapshot. Retry after assemble.py finishes.")
    print(f"Frozen {len(files)} inputs, {len(data['meshes'])} batches", flush=True)
    return data


def blender(command, threads, *, test=False):
    for name in ("optix", "tmp"):
        (CACHE / name).mkdir(exist_ok=True, parents=True)
    env = dict(os.environ, OPTIX_CACHE_PATH=str(CACHE / "optix"), PYTHONDONTWRITEBYTECODE="1",
               TEMP=str(CACHE / "tmp"), TMP=str(CACHE / "tmp"), BLENDER_USER_RESOURCES=str(CACHE / "tmp"))
    scene = [] if test else [str(INPUT / "after_rain.blend")]
    script = "lightmap_cycles_test.py" if test else "lightmap_cycles.py"
    subprocess.run([command, "-b", "--factory-startup", "--disable-autoexec", "-noaudio",
                    "-t", str(threads), *scene,
                    "--python-exit-code", "1", "--python", str(Path(__file__).with_name(script).resolve()),
                    "--", str(CACHE)], check=True, env=env, cwd=CACHE)


def save(path, data):
    path.write_text(json.dumps(data, indent=2, allow_nan=False) + "\n", encoding="utf8")


def bake_mode(key, requested=None, *, preview=False):
    """Match certified probes, including --single-state builds from assemble.py."""
    from common_bake import probe_mode
    if preview and requested is not None:
        return requested
    installed = probe_mode(key)
    if installed is None:
        return requested is True
    if requested is not None and requested != installed:
        expected = "--dual-state" if installed else "--single-state"
        flags = "--bake-probes --bake-lightmaps" + ("" if requested else " --single-state")
        raise ValueError(f"Installed probes require {expected}. To switch modes, run assemble.py {flags}.")
    return installed


def ensure_current(job, *, preview=False):
    from common_bake import fingerprint
    if job["fingerprint"] != fingerprint():
        raise RuntimeError("Static lighting inputs changed during the bake. Re-run lightmap.py.")
    # Probe mode can change even when the scene fingerprint stays identical.
    bake_mode(job["fingerprint"], job.get("dual_state", False), preview=preview)


def check_image(path, job):
    """The scene stores a page-relative UV transform even for two states."""
    height = job["size"]
    width = height * (2 if job.get("dual_state") else 1)
    with Image.open(path) as image:
        if image.mode != "RGBA" or image.size != (width, height):
            raise ValueError(f"Expected {width}x{height} RGBA lightmap at {path}")
    return width


def publish(page, image, receivers, job):
    from lightmap_atlas import PAGES
    if page not in PAGES or image.name != page + ".png" or OUTPUT.resolve() != OUTPUT.absolute():
        raise ValueError(f"Unexpected lightmap output {page}")
    target = OUTPUT / image.name
    sidecar = target.with_suffix(".png.meta")
    if (target.exists() or sidecar.exists()) and not owned_sidecar(sidecar, page):
        raise ValueError(f"Refusing to replace unrelated asset {target}")
    width = check_image(image, job)
    for name, entry in receivers.items():
        entry["sha256"] = digest(INPUT / "models" / f"{name}.glb")
    meta = image.with_suffix(".png.meta")
    settings = fields(dict(uid=uid("lightmap/" + page), importer_version=1, kind="texture"))
    # Global auto resizing can merge narrow UV1 gutters. Fix the size for
    # all targets and leave the platform-specific lightmap format intact.
    settings += "\n[texture]\n" + fields(dict(texture_type="lightmap", color_space="linear",
                                            generate_mips=False, max_size=width))
    meta.write_text(settings, encoding="utf8")
    OUTPUT.mkdir(parents=True, exist_ok=True)
    ensure_current(job)
    invalidate(job["fingerprint"], dual_state=job.get("dual_state", False))
    index = OUTPUT / INDEX
    manifest = read_index(index)
    manifest["pages"][page] = dict(sha256=digest(image), receivers=receivers, **job)
    save(CACHE / INDEX, manifest)
    ensure_current(job)
    # No incomplete PNGs or temporary files in the asset scanner's tree.
    for src in (meta, image, CACHE / INDEX):
        src.replace(OUTPUT / src.name)
    # An export can finish while the three files are being installed. Keep
    # the original signature on disk and never report a stale page as current.
    ensure_current(job)
    print(f"Published {page}: {len(receivers)} receivers", flush=True)


def main():
    from common_bake import fingerprint
    from lightmap_atlas import PAGES, pack, prepare
    from lightmap_cycles import switch_lights
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--blender", default="blender")
    ap.add_argument("--threads", type=int, default=4)
    ap.add_argument("--device", choices=("CPU", "OPTIX", "CUDA", "HIP", "METAL", "ONEAPI"), default="CPU")
    ap.add_argument("--page", choices=PAGES, action="append")
    modes = ap.add_mutually_exclusive_group()
    modes.add_argument("--dual-state", action="store_true", default=None,
                       help="Bake workshop lights on (left) and off (right)")
    modes.add_argument("--single-state", dest="dual_state", action="store_false",
                       help="Bake only the lit state in a square texture")
    ap.add_argument("--preview", action="store_true", help="512px proof per state, street by default. Do not publish.")
    ap.add_argument("--samples", type=int, help="Indirect samples per texel")
    ap.add_argument("--sky-samples", type=int, help="Sky samples per texel")
    ap.add_argument("--contact-samples", type=int, help="Groups of four short hemisphere rays")
    args = ap.parse_args()
    pages = args.page or (("street",) if args.preview else PAGES)
    job = dict(device=args.device, size=512 if args.preview else 2048)
    for name, default in (("samples", 384), ("sky_samples", 192), ("contact_samples", 24)):
        value = getattr(args, name)
        job[name] = value if value is not None else default // 8 if args.preview else default
        if not 1 <= job[name] <= 65536 or args.threads < 1:
            ap.error("Expected positive threads and 1..65536 samples")
    job["fingerprint"] = fingerprint()
    try:
        job["dual_state"] = bake_mode(job["fingerprint"], args.dual_state, preview=args.preview)
    except ValueError as error:
        ap.error(str(error))
    if job["dual_state"]:
        rig = json.loads((WORK / "lights.json").read_text(encoding="utf8"))
        if not switch_lights(rig):
            ap.error("--dual-state requires a switchable shop light")
    print("Lightmaps:", "dual-state (on/off)" if job["dual_state"] else "single-state (on)", flush=True)
    data = snapshot()
    ensure_current(job, preview=args.preview)
    save(CACHE / "job.json", job)
    for page in pages:
        print(f"Preparing {page}", flush=True)
        bounds = prepare(page, job["size"], data["meshes"], CACHE)
        if not bounds:
            print(f"No receivers on {page}, skipping")
            continue
        save(CACHE / (page + ".json"), bounds)
        blender(args.blender, args.threads)
        passes = CACHE / (page + ".npz")
        (CACHE / "passes.npz").replace(passes)
        image = CACHE / (page + ".png")
        receivers = pack(image, passes, bounds)
        if not args.preview:
            publish(page, image, receivers, job)


if __name__ == "__main__":
    main()

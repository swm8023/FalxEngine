"""Bake the static alley, courtyard and workshop after the Blender export.

python -B engine/tools/after_rain/irradiance.py --blender blender
"""
import argparse
from contextlib import ExitStack
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile

from common import EXPORT, STREET, WORK, atomic_output
from common_bake import fingerprint, probe_current, stamp_probe
from lightmap_cycles import switch_lights

DEFAULT_GAIN = 1.55
VOLUME = STREET.with_suffix(".hdr.irradiance.bin")
REFLECTIONS = STREET.with_suffix(".hdr.reflections.bin")

# Centre, proxy bounds, inner fade, radiance gain and influence in Blender
# metres. The threshold is confined between the jambs. Its overlap with the
# shop and street keeps the open door continuous without covering the walls.
# The street is open to the sky. Keep its far transition in the court and
# retain a cool exterior reflection even on metal inside the open workshop.
ALLEY = (.30, -1.05, 1.25, -2.25, -6., -.88, 2.07, 10.5, 6., 1.5, 1., .46)
THRESHOLD = (1.95, -.92, 1.16, .95, -1.69, -.38, 3.08, -.12, 2.38, .44, 1., .50)
WORKSHOP = (3.26, -.52, 1.15, 1.98, -2., -.45, 7., 3., 3.5, .5, 1., .56)
# Project the arch onto its actual north wall. Keep the floor and side
# gutters inside the box through the entire transition back into the alley.
COURTYARD = (.19, 12.79, .86, -3.70, 2.05, -1.81, 3.92, 14.025, 5.10, 1.62, 1., .795)


def _record(path):
    return path.with_name(path.name + ".json")


def _settings(path, key):
    if key is None or not probe_current(path, key):
        return None
    settings = json.loads(_record(path).read_text(encoding="utf8")).get("settings")
    if not isinstance(settings, dict) or not isinstance(settings.get("single_state"), bool):
        return None
    switches = settings.get("switch_lights", [])
    if not isinstance(switches, list) or not all(isinstance(s, str) for s in switches):
        return None
    return settings


def _compatible(a, b):
    if a is None or b is None:
        return True
    if (a["single_state"] != b["single_state"]
            or sorted(a.get("switch_lights", [])) != sorted(b.get("switch_lights", []))):
        return False
    if a.get("quality") != b.get("quality"):
        print("Warning: irradiance and reflection probes have different quality presets.", flush=True)
    return True


def invalidate(key=None):
    """Keep valid probes across camera or dynamic edits to the same static scene."""
    pair = {path: _settings(path, key) for path in (VOLUME, REFLECTIONS)}
    compatible = _compatible(*pair.values())
    if not compatible:
        print("Probe lighting states differ. Retiring both files. Use --bake-probes to rebuild.", flush=True)
    for path, settings in pair.items():
        if compatible and settings is not None:
            continue
        for file in (path, _record(path)):
            if file.exists():
                previous = WORK / "previous" / file.name
                previous.parent.mkdir(parents=True, exist_ok=True)
                file.replace(previous)
                print(f"Moved obsolete probes to {previous}. Use --bake-probes to rebuild.", flush=True)


def _snapshot(*paths):
    # The reference scene is hundreds of megabytes. Guard against a re-export
    # while Cycles is running without hashing it on every invocation.
    files = []
    for path in paths:
        if not path.is_file():
            raise FileNotFoundError(f"{path} missing. Run assemble.py to export the scene first.")
        stat = path.stat()
        files.append((stat.st_ino, stat.st_mtime_ns, stat.st_size))
    return files


def _check_inputs(inputs, key):
    paths = (STREET, WORK / "after_rain.blend", WORK / "lights.json", EXPORT)
    if inputs != _snapshot(*paths) or key != fingerprint():
        raise RuntimeError("Scene inputs changed during baking. Re-run --bake-probes.")


def publish(pending, key, inputs):
    """Install staged files and their certificates after final input validation."""
    pending = list(pending)
    pair = {}
    for staging, target in pending:
        settings = _settings(staging, key)
        if settings is None:
            raise RuntimeError(f"Missing or stale probe certificate for {staging}")
        if target in (VOLUME, REFLECTIONS):
            pair[target] = settings
    if pair:
        # A second worker may have published the other capture during this bake.
        for path in (VOLUME, REFLECTIONS):
            if path not in pair:
                pair[path] = _settings(path, key)
        if not _compatible(*pair.values()):
            raise RuntimeError("Probe lighting states differ. Omit --only to rebuild both files.")
    # On Windows a rename preserves the private ACL of TemporaryDirectory.
    # Write new sibling files so that they inherit the destination's permissions.
    # Prepare all copies before committing any. ExitStack closes in reverse
    # order, installing the certificate after each corresponding payload.
    with ExitStack() as drafts:
        for staging, target in reversed(pending):
            for src, dest in ((_record(staging), _record(target)), (staging, target)):
                out = drafts.enter_context(atomic_output(dest))
                with src.open("rb") as stream:
                    shutil.copyfileobj(stream, out)
                out.flush()
        _check_inputs(inputs, key)
    for _, target in pending:
        print(f"Published {target}", flush=True)


def bake(blender="blender", *, output=None, spacing=None, samples=None, gain=DEFAULT_GAIN,
         device="CPU", threads=8, only=None, reflection_samples=None, quality="final",
         single_state=False):
    if output and not only:
        only = "irradiance"
    preview = quality == "preview"
    if samples is None:
        samples = 48 if preview else 192
    if spacing is None:
        spacing = .65 if preview else .45
    if reflection_samples is None:
        reflection_samples = 16 if preview else 64
    blend = WORK / "after_rain.blend"
    rig = WORK / "lights.json"
    inputs = _snapshot(STREET, blend, rig, EXPORT)
    key = fingerprint()
    config = json.loads(rig.read_text(encoding="utf8"))
    cache = WORK / "optix"
    cache.mkdir(exist_ok=True)
    command = [
        str(blender), "-b", "--factory-startup", "--disable-autoexec", str(blend),
        "-t", str(threads), "--python-exit-code", "1", "--python",
        str(Path(__file__).resolve().with_name("probe_cycles.py")), "--",
    ]
    options = ["--device", device]
    if not config["mixed_lights"]:
        options.append("--all-static")
    for name in config["mixed_lights"]:
        options.extend(["--mixed-light", name])
    for name in config["exclude"]:
        options.extend(["--exclude", name])
    switches = [] if single_state else switch_lights(config)
    for name in switches:
        options.extend(["--switch-light", name])
    env = dict(os.environ, OPTIX_CACHE_PATH=str(cache), PYTHONDONTWRITEBYTECODE="1")
    jobs = []
    if only != "reflections":
        # Keep at least one grid cell of padding around the workshop, alley
        # floor and the north courtyard facade, including the illuminated arch.
        jobs.append(("irradiance", VOLUME, [
            "--min", "-4.9", "-5.4", "-0.8", "--max", "7.9", "15.0", "5.9",
            "--spacing", str(spacing), "--samples", str(samples), "--gain", str(gain),
        ]))
    if only != "irradiance":
        probes = [ALLEY]
        if "shop_pendant" in config["mixed_lights"]:
            probes.extend([THRESHOLD, WORKSHOP])
        if "yard_threshold" in config["mixed_lights"]:
            probes.append(COURTYARD)
        width = 256 if preview else 512
        capture = ["--width", str(width), "--size", str(width // 2), "--samples", str(reflection_samples)]
        for p in probes:
            capture.extend(["--probe", *map(str, p)])
        jobs.append(("reflections", REFLECTIONS, capture))

    # Finish both captures before replacing either file. An interrupted
    # reflection bake should not invalidate the previous, complete pair.
    with tempfile.TemporaryDirectory(dir=WORK) as scratch:
        pending = []
        for tool, target, extra in jobs:
            target = Path(output).resolve() if output else target
            staging = Path(scratch) / target.name
            settings = dict(tool=tool, quality=quality, single_state=not switches,
                            switch_lights=switches, samples=samples, spacing=spacing, gain=gain,
                            device=device, reflection_samples=reflection_samples, extra=extra)
            if tool == "reflections":
                settings["camera_only_mixed_emission"] = True
            if len(jobs) == 1 and target in (VOLUME, REFLECTIONS):
                other = REFLECTIONS if target == VOLUME else VOLUME
                if not _compatible(settings, _settings(other, key)):
                    raise RuntimeError("Probe lighting states differ. Omit --only to rebuild both files.")
            args = [*command, tool, str(staging), *options, *extra]
            subprocess.run(args, check=True, cwd=WORK, env=env)
            _check_inputs(inputs, key)
            prefix = b"FLXIRR0" if tool == "irradiance" else b"FLXRCP0"
            with staging.open("rb") as stream:
                if stream.read(8) != prefix + (b"2" if switches else b"1"):
                    raise RuntimeError(f"Unexpected {tool} format or lighting state count.")
            stamp_probe(staging, key, settings)
            pending.append((staging, target))
        publish(pending, key, inputs)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--blender", default="blender")
    parser.add_argument("--only", choices=["irradiance", "reflections"])
    parser.add_argument("--single-state", action="store_true", help="Capture the lit workshop only")
    parser.add_argument("--output", type=Path, help="Override a single output (default: irradiance)")
    parser.add_argument("--quality", choices=["preview", "final"], default="final")
    parser.add_argument("--reflection-samples", type=int)
    parser.add_argument("--spacing", type=float)
    parser.add_argument("--samples", type=int)
    parser.add_argument("--gain", type=float, default=DEFAULT_GAIN)
    parser.add_argument("--device", default="CPU")
    parser.add_argument("--threads", type=int, default=8)
    bake(**vars(parser.parse_args()))

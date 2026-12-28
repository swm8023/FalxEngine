"""The static lighting inputs shared by the alley exporter and both Cycles bakers."""
import hashlib
import json
from pathlib import Path

from common import ARCHIVE_SHA256, IBL_STRENGTH, MODELS, STREET, WORK, atomic_output


def _digest(file):
    with file.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def _read(file):
    try:
        data = json.loads(file.read_text(encoding="utf8"))
        return data if isinstance(data, dict) else {}
    except (FileNotFoundError, json.JSONDecodeError):
        return {}


def _publish(file, value):
    # Lightmap and probe workers may share a read-only input snapshot.
    # Give them complete records, even if a bake is interrupted.
    raw = json.dumps(value, allow_nan=False, sort_keys=True, indent=2) + "\n"
    with atomic_output(file) as temp:
        temp.write(raw.encode("utf8"))


def _stat(file):
    s = file.stat()
    return [s.st_ino, s.st_size, s.st_mtime_ns, s.st_ctime_ns]


def fingerprint(*, work=WORK, street=STREET, models=MODELS):
    """Hash static geometry, shading, world, and the exact mixed-light rig.

    The Blend itself contains volatile Blender session data, the camera, and
    animated props. Use the evaluated static GLBs and authored PBR inputs
    instead. Cache content digests by file identity and nanosecond stamps.
    The stamps and machine-specific absolute paths never enter the result.
    """
    data = json.loads((work / "export.json").read_text(encoding="utf8"))
    rig = json.loads((work / "lights.json").read_text(encoding="utf8"))
    excluded = set(rig["exclude"])
    static = {m["name"]: m for m in data["meshes"]
              if not m.get("dynamic") and m["name"] not in excluded
              and not m["name"].startswith("puddles")}
    lights = {l["name"]: l for l in data["lights"] if l["name"] not in excluded}
    files = {"sky": street}
    for name in static:
        if Path(name).name != name:
            raise ValueError(f"Invalid model name: {name}")
        files["model/" + name] = models / (name + ".glb")

    # Include the layered source shaders too. The road, in particular, uses
    # additional scans beyond the direct inputs in the Falx PBR manifest.
    for file in (work / "textures").glob("*"):
        if file.suffix.lower() in {".png", ".jpg", ".exr", ".hdr"}:
            files["alley/textures/" + file.name] = file
    materials = {}
    for name in {mat for record in static.values() for mat in record["materials"]}:
        info = dict(data["materials"][name])
        images = {}
        for slot, filename in info.get("images", {}).items():
            path = Path(filename)
            if path.suffix == ".npy" and path.parent == work / "linear":
                path = work / "textures" / (path.stem + ".exr")
            key = path.relative_to(work.parent).as_posix()
            files[key] = path
            images[slot] = key
        info["images"] = images
        materials[name] = info

    cache = work / "bake-digests.json"
    old, current, digests = _read(cache), {}, {}
    for key, path in files.items():
        stamp = _stat(path)
        entry = old.get(key)
        if not entry or entry[0] != stamp:
            entry = [stamp, _digest(path)]
            if stamp != _stat(path):
                raise RuntimeError(f"Lighting input changed during hashing: {path}")
        current[key] = entry
        digests[key] = entry[1]
    if current != old:
        _publish(cache, current)
    payload = dict(schema=1, source=ARCHIVE_SHA256, meshes=static, materials=materials,
                   world=data.get("ibl_strength", IBL_STRENGTH), mixed=sorted(rig["mixed_lights"]),
                   lights=lights, files=digests)
    raw = json.dumps(payload, sort_keys=True, separators=(",", ":"), allow_nan=False)
    return hashlib.sha256(raw.encode("utf8")).hexdigest()


def exported_inputs(*, fresh=False):
    """Tie an incremental build to the actual frozen Cycles scene."""
    file = WORK / "lighting-export.json"
    current = dict(fingerprint=fingerprint(), blend=_stat(WORK / "after_rain.blend"))
    if fresh:
        _publish(file, current)
    elif current != _read(file):
        raise RuntimeError("Static lighting inputs changed. Run assemble.py without --scene-only or --reuse-export.")
    return current["fingerprint"]


def stamp_probe(target, key, settings):
    """Record source and render settings beside the finished probe file."""
    _publish(target.with_name(target.name + ".json"),
             dict(fingerprint=key, sha256=_digest(target), settings=settings))


def probe_current(path, key):
    info = _read(path.with_name(path.name + ".json"))
    return (path.is_file() and info.get("fingerprint") == key
            and info.get("sha256") == _digest(path))


def probe_mode(key, *, street=STREET, work=WORK):
    """Return True for dual, False for single, None for an unbaked scene.

    Inspect the payload header as well as the settings. The two capture
    pipelines must agree on which lamps are disabled in the second state.
    """
    found = set()
    rig = _read(work / "lights.json")
    for name, magic in (("irradiance", b"FLXIRR0"), ("reflections", b"FLXRCP0")):
        file = street.with_name(street.name + "." + name + ".bin")
        if not file.is_file():
            continue
        with file.open("rb") as stream:
            header = stream.read(8)
        dual = header == magic + b"2"
        settings = _read(file.with_name(file.name + ".json")).get("settings", {})
        if (not probe_current(file, key) or header not in (magic + b"1", magic + b"2")
                or settings.get("single_state") is not (not dual)):
            raise ValueError(f"Probe header or source no longer matches {file}")
        switches = tuple(sorted(settings.get("switch_lights", [])))
        if dual and rig:
            expected = sorted(n for n in rig["mixed_lights"] if n.startswith("shop_"))
            if not expected or list(switches) != expected:
                raise ValueError(f"Probe switches no longer match the shop lighting circuit: {file}")
        found.add((dual, switches))
    if len(found) > 1:
        raise ValueError("Irradiance and reflection probes must switch the same lighting circuit")
    return next(iter(found))[0] if found else None

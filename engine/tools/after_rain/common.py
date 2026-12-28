"""Shared paths and identifiers for the After the Rain conversion."""
from contextlib import contextmanager
import hashlib
import json
from pathlib import Path
import re
from tempfile import NamedTemporaryFile
import uuid

TOOLS = Path(__file__).resolve().parents[1]
ROOT = TOOLS.parents[1]
WORK = ROOT / "build/verification/after-rain/alley"
PROJECT = ROOT / "examples/after-the-rain"
ASSETS = PROJECT / "assets"
MODELS = ASSETS / "models/alley"
MATERIALS = ASSETS / "materials/alley"
TEXTURES = ASSETS / "textures/alley"
STREET = ASSETS / "env/street.hdr"
BLEND = WORK / "ph_hidden_alley.blend"
EXPORT = WORK / "export.json"
IBL_STRENGTH = .78
ARCHIVE_SHA256 = "3dd51c6dc7aad321e6cd4bada26785d87cdf376e649f20aa4f87ef5cf127e151"


def uid(key):
    return str(uuid.uuid5(uuid.NAMESPACE_URL, f"falx:after-the-rain:{key}"))


def slug(name):
    return re.sub("[^a-z0-9]+", "_", name.lower()).strip("_")


def fields(values):
    return "".join(f"{k} = {json.dumps(v, allow_nan=False)}\n" for k, v in values.items())


def write(path, data):
    path.parent.mkdir(exist_ok=True, parents=True)
    content = data.encode("utf8") if isinstance(data, str) else data
    if not path.exists() or path.read_bytes() != content:
        path.write_bytes(content)


@contextmanager
def atomic_output(path):
    """Replace a working file only after the producer and the close both succeed."""
    path.parent.mkdir(exist_ok=True, parents=True)
    output = NamedTemporaryFile(dir=path.parent, prefix=path.name + ".", suffix=".part", delete=False)
    temporary = Path(output.name)
    try:
        with output:
            yield output
        temporary.replace(path)
    finally:
        temporary.unlink(missing_ok=True)


def _cache_digest(path):
    # Source textures are pinned by the archive digest. Include the conversion
    # recipe and file name so two valid caches cannot be interchanged.
    key = f"{ARCHIVE_SHA256}:linear-u8-v1:{path.name}"
    with path.open("rb") as stream:
        digest = hashlib.file_digest(stream, "sha256").hexdigest()
    return f"{key}:{digest}".encode("utf8")


def cache_valid(path):
    try:
        return path.with_suffix(path.suffix + ".sha256").read_bytes() == _cache_digest(path)
    except FileNotFoundError:
        return False


@contextmanager
def cache_output(path):
    """An interrupted write has either the previous valid data or a stale digest."""
    with atomic_output(path) as stream:
        yield stream
    with atomic_output(path.with_suffix(path.suffix + ".sha256")) as stamp:
        stamp.write(_cache_digest(path))


def meta(path, key, kind, **settings):
    asset = uid(key)
    text = fields(dict(uid=asset, importer_version=1, kind=kind))
    write(path.with_name(path.name + ".meta"), text + f"\n[{kind}]\n" + fields(settings))
    return asset


def xyz(coords):
    """Blender right-handed Z-up metres to Falx right-handed Y-up metres."""
    x, y, z = coords
    return [float(x), float(z), -float(y)]

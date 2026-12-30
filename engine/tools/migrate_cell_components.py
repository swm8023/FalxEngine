"""Split embedded renderer attachments in falx.ecs v2 scene sources (Python 3.11+).

    python -B engine/tools/migrate_cell_components.py --check --diff examples/small-scene
    python -B engine/tools/migrate_cell_components.py --write examples/small-scene

Pass one or more project roots. Exit 0 for clean/success, 1 for pending
changes in check mode, 2 for conflicts or errors. Preflight covers all roots.
"""
import argparse
from difflib import unified_diff
import json
import math
from pathlib import Path
import re
import shutil
import sys
import tempfile
import tomllib


FIELDS = {"lightmap": "falx.lightmap", "reflection_plane": "falx.planar_reflection"}
WORK = Path(__file__).resolve().parents[2] / "build/verification/ecs-cell-layout"


def _number(v):
    return type(v) in (int, float) and math.isfinite(v)


def _vector(value, size):
    return isinstance(value, list) and len(value) == size and all(map(_number, value))


def _component(key, value):
    if key == "reflection_plane":
        if not _vector(value, 4):
            raise ValueError("invalid reflection_plane")
        return dict(version=1, plane=value)
    if (not isinstance(value, dict)
            or value.keys() - {"texture", "uv_transform", "scale", "dual_state", "baked_model"}
            or not isinstance(value.get("texture"), str)
            or not _vector(value.get("uv_transform"), 4)
            or not _number(value.get("scale"))
            or not isinstance(value.get("dual_state", False), bool)
            or "baked_model" in value and not _vector(value["baked_model"], 16)):
        raise ValueError("invalid lightmap")
    return dict(version=1, **value)


def _matches(current, moved):
    # Only the v1 component version is implicit. Compare typed payloads
    # including explicit defaults (Python equality alone equates False and 0).
    if not isinstance(current, dict):
        return False
    current = {"version": 1, **current}
    return json.dumps(current, sort_keys=True) == json.dumps(moved, sort_keys=True)


def _split_components(entities):
    """Build the expected document in place and record which tables to insert."""
    changes, errors = {}, []
    for index, row in enumerate(entities):
        entity = row["id"]
        components = row["components"]
        if not isinstance(components, dict):
            raise ValueError(f"entity {entity}: expected a components table")
        renderer = components.get("falx.mesh_renderer", {})
        version = renderer.get("version", 1) if isinstance(renderer, dict) else None
        if type(version) is not int or version != 1:
            raise ValueError(f"entity {entity}: expected falx.mesh_renderer v1")
        for key, target in FIELDS.items():
            if key not in renderer:
                continue
            additions = changes.setdefault(index, set())
            try:
                moved = _component(key, renderer.pop(key))
                if target not in components:
                    components[target] = moved
                    additions.add(key)
                elif not _matches(components[target], moved):
                    errors.append(f"entity {entity}: conflict between falx.mesh_renderer.{key} and {target}")
            except (ValueError, TypeError) as exc:
                errors.append(f"entity {entity}: {exc}")
    if errors:
        raise ValueError("; ".join(errors))
    return changes


# Only locate separators outside TOML strings, comments and nested values.
# tomllib owns parsing and verifies every edit against the expected document.
_TOKEN = re.compile(
    r'''"""(?:\\.|(?!""")[^\\])*"{3,5}|'''
    r"""'''.*?'{3,5}|"""
    r'''"(?:\\.|[^"\\])*"|'[^']*'|#[^\n]*|[][{},\n]''', re.DOTALL)
_SECTION = re.compile(r'''\s*\[\s*entities\s*\.\s*components\s*
    (?:\.\s*(?P<renderer>["']falx\.mesh_renderer["'])\s*
        (?:\.\s*(?P<lightmap>["']?lightmap["']?)\s*)?
    )?\]''', re.VERBOSE)


def _parts(text, separator):
    start = depth = 0
    for match in _TOKEN.finditer(text):
        token = match[0][0]
        if token in "[{":
            depth += 1
        elif token in "]}":
            depth -= 1
        elif depth == 0 and token == separator:
            yield text[start:match.start()]
            start = match.start() + 1
    yield text[start:]


def _key(text):
    return text.strip().strip("'\"")


def _comments(text):
    return (m[0] for m in _TOKEN.finditer(text) if m[0].startswith("#"))


def _inline(line, additions):
    code = next(_parts(line, "#"))
    start, end = code.index("{") + 1, code.rindex("}")
    kept, extra = [], []
    for item in _parts(code[start:end], ","):
        key, _, value = item.partition("=")
        key = _key(key)
        if key not in FIELDS:
            kept.append(item)
        elif key in additions:
            body = value.strip()[1:-1].strip() if key == "lightmap" else "plane = " + value.strip()
            extra.append(f'"{FIELDS[key]}" = {{ version = 1, {body} }}')
        else:
            extra.extend(_comments(item))
    return [line[:start] + ",".join(kept).rstrip() + " " + line[end:], *extra]


def _sections(text):
    lines = []
    for line in _parts(text, "\n"):
        if line.lstrip().startswith("[") and lines:
            yield lines
            lines = []
        lines.append(line)
    yield lines


def _expanded(lines, additions):
    # Keep renderer settings after an attachment in the renderer's table.
    # Move the preceding comment and the entire (possibly multiline) value.
    kept, extra, comments = [], [], []
    for line in lines:
        if not line.strip() or line.lstrip().startswith("#"):
            comments.append(line)
            continue
        name, _, value = line.partition("=")
        key = _key(name)
        if key not in FIELDS:
            kept.extend([*comments, line])
        elif key in additions:
            extra.extend([*comments, f'[entities.components."{FIELDS[key]}"]', "version = 1"])
            if key == "reflection_plane":
                extra.append("plane =" + value)
            else:
                end = next(_parts(value, "#")).rindex("}")
                extra.extend(item.strip() for item in _parts(value[value.index("{") + 1:end], ","))
                extra[-1] += value[end + 1:]
        else:
            kept.extend(comments)
            kept.extend(_comments(line))
        comments = []
    return kept + extra + comments


def _rewrite(text, changes):
    result = []
    entity = -1
    for lines in _sections(text):
        header = lines[0]
        if re.match(r"\s*\[\[\s*entities\s*\]\]", header):
            entity += 1
        table = _SECTION.match(header)
        if entity not in changes or not table:
            result.extend(lines)
            continue
        additions = changes[entity]
        if table["lightmap"]:
            if "lightmap" in additions:
                result.append('[entities.components."falx.lightmap"]' + header[table.end():])
                result.append("version = 1")
                result.extend(lines[1:])
            else:
                result.extend(_comments("\n".join(lines)))
        elif table["renderer"]:
            result.extend(_expanded(lines, additions))
        else:
            for line in lines:
                if _key(line.partition("=")[0]) == "falx.mesh_renderer":
                    result.extend(_inline(line, additions))
                else:
                    result.append(line)
    return "\n".join(result)


def migrate(source):
    """Return source bytes after a verified edit, unchanged for a clean scene."""
    text = source.decode("utf8")
    doc = tomllib.loads(text)
    if (doc.get("format"), doc.get("version"), doc.get("kind")) != ("falx.ecs", 2, "scene"):
        raise ValueError("expected a falx.ecs v2 scene")
    changes = _split_components(doc.get("entities", []))
    if not changes:
        return source
    newline = "\r\n" if "\r\n" in text else "\n"
    result = _rewrite(text.replace("\r\n", "\n"), changes)
    if tomllib.loads(result) != doc:
        ids = [doc["entities"][i]["id"] for i in changes]
        raise ValueError(f"unsupported source layout for entities {ids}, no safe edit")
    return result.replace("\n", newline).encode("utf8")


def _copy_windows_permissions(path, draft):
    # A rename preserves the temporary folder's private access rules. Copy
    # the source DACL, including inherited entries, before committing any file.
    import ctypes
    from ctypes import wintypes

    api = ctypes.WinDLL("advapi32", use_last_error=True)
    dacl = 0x04  # DACL_SECURITY_INFORMATION
    args = [wintypes.LPCWSTR, wintypes.DWORD, wintypes.LPVOID]
    api.GetFileSecurityW.argtypes = args + [wintypes.DWORD, wintypes.LPDWORD]
    api.SetFileSecurityW.argtypes = args
    needed = wintypes.DWORD()
    api.GetFileSecurityW(str(path), dacl, None, 0, ctypes.byref(needed))
    if not needed.value:
        raise ctypes.WinError(ctypes.get_last_error())
    descriptor = ctypes.create_string_buffer(needed.value)
    if not api.GetFileSecurityW(str(path), dacl, descriptor, len(descriptor), ctypes.byref(needed)):
        raise ctypes.WinError(ctypes.get_last_error())
    if not api.SetFileSecurityW(str(draft), dacl, descriptor):
        raise ctypes.WinError(ctypes.get_last_error())


def _write(changes):
    # Stage every result before replacing any source. Keep temporary files
    # out of assets, where watchers can otherwise import them as new files.
    WORK.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=WORK) as folder:
        staged = {}
        for index, path in enumerate(changes):
            draft = Path(folder) / str(index)
            draft.write_bytes(changes[path][1])
            if sys.platform == "win32":
                _copy_windows_permissions(path, draft)
            shutil.copymode(path, draft)
            staged[path] = draft
        for path, (source, _) in changes.items():
            if path.read_bytes() != source:
                raise ValueError(f"{path} changed during preflight")
        for path, draft in staged.items():
            draft.replace(path)


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--check", action="store_true", help="report pending migrations without writing")
    mode.add_argument("--write", action="store_true", help="apply after preflight succeeds")
    parser.add_argument("--diff", action="store_true", help="show unified diffs")
    parser.add_argument("projects", type=Path, nargs="+")
    args = parser.parse_args(argv)
    changes = {}
    failed = False
    for project in args.projects:
        assets = project.resolve() / "assets"
        scenes = sorted(assets.rglob("*.scene.toml"))
        if not scenes:
            print(f"{project}: no scene files under assets", file=sys.stderr)
            failed = True
        for path in scenes:
            label = f"{project}: {path.relative_to(assets.parent).as_posix()}"
            try:
                if path.resolve() != path:
                    raise ValueError("refusing to migrate a linked path")
                source = path.read_bytes()
                result = migrate(source)
            except (OSError, ValueError, KeyError, TypeError) as exc:
                print(f"{label}: {exc}", file=sys.stderr)
                failed = True
                continue
            if result == source:
                print(f"{label}: clean")
                continue
            changes[path] = (source, result)
            print(f"{label}: pending")
            if args.diff:
                print("".join(unified_diff(source.decode().splitlines(True), result.decode().splitlines(True),
                                           fromfile=str(path), tofile=str(path))), end="")
    if failed:
        print("Preflight failed. No files written.", file=sys.stderr)
        return 2
    if args.write and changes:
        try:
            _write(changes)
        except (OSError, ValueError) as exc:
            print(f"Write failed: {exc}", file=sys.stderr)
            return 2
    print(f"{len(changes)} file(s) {'written' if args.write else 'pending'}")
    return int(args.check and bool(changes))


if __name__ == "__main__":
    sys.exit(main())

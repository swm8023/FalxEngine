"""Write generated ECS documents and their single-geometry mesh definitions."""
from collections import Counter
import json
import struct
import tomllib
from uuid import UUID


DEFAULT_MATERIAL = "69cc0ffa-e38b-5db4-86fd-a51067c1dcfa"
CUBE = "d7b6e9ed-5167-5e12-8de7-6ee235e18c49"
PLANE = "348872f9-be24-5367-b82f-097f98255ae6"
SPHERE = "0f49af50-face-53e6-9701-4e87a9a05912"


def glb_header(path):
    with path.open("rb") as f:
        magic, version, total, size, kind = struct.unpack("<4sIII4s", f.read(20))
        if (magic, version, total, kind) != (b"glTF", 2, path.stat().st_size, b"JSON") or size > total - 20:
            raise ValueError(f"Invalid GLB: {path}")
        return json.loads(f.read(size))


def _slot(primitive, material, fallback):
    for source in (primitive, material):
        extras = source.get("extras")
        if not isinstance(extras, dict) or "falx_slot" not in extras:
            continue
        slot = extras["falx_slot"]
        if type(slot) is int and 0 <= slot < 2**64:
            return str(slot)
        if isinstance(slot, str) and slot.strip() and len(slot.encode("utf8")) <= 256:
            return slot
        raise ValueError(f"Invalid falx_slot {slot!r}")
    return fallback


def _mesh_name(raw, index):
    # The cooker's sanitize_sub_name also treats an existing underscore as a separator.
    name = []
    for char in raw:
        if char in "_-" or char.isascii() and char.isalnum():
            name.append(char.lower())
        elif name and name[-1] != "_":
            name.append("_")
    return "".join(name).strip("_") or f"mesh_{index}"


def _geometry(uid, path, index, model):
    """Match the GLB importer's original slot identity and effective defaults independently."""
    doc = glb_header(path)
    mesh = doc["meshes"][index]
    parts = mesh["primitives"]
    name = _mesh_name(mesh.get("name", ""), index)
    materials = {s["source_index"]: s for s in model.get("sub_assets", []) if s["kind"] == "Material"}
    overrides = model.get("material_overrides", {})
    # Explicit IDs, even ones that look like generated range names, always win.
    names = []
    for part in parts:
        original = part.get("material")
        source = doc["materials"][original] if original is not None else {}
        fallback = materials.get(original, {}).get("uid", "main" if len(parts) == 1 else None)
        names.append(_slot(part, source, fallback))
    explicit = set(names)
    slots, ranges, bounds = {}, [], []
    for i, part in enumerate(parts):
        position = doc["accessors"][part["attributes"]["POSITION"]]
        bounds.extend((position["min"], position["max"]))
        original = part.get("material")
        slot = names[i]
        if slot is None:
            base = slot = f"range/{uid}/{i}"
            suffix = 0
            while slot in explicit:
                suffix += 1
                slot = f"{base}/{suffix}"
        ranges.append(slot)
        display = f"slot_{i}"
        keys = [f"{name}:{i}", display]
        if names[i] is not None:
            keys.insert(0, f"slot:{slot}")
        default = next((overrides[key] for key in keys if key in overrides), None)
        if default is None:
            variants = part.get("extensions", {}).get("KHR_materials_variants", {}).get("mappings", [])
            selected = next((m["material"] for m in variants if model.get("active_variant") in m["variants"]), original)
            sub = materials.get(selected, {})
            default = DEFAULT_MATERIAL if selected is None else sub.get("extracted_to", sub.get("uid"))
        if slot in slots and slots[slot]["default_material"] != default:
            raise ValueError(f"{path}: conflicting defaults for slot {slot}")
        slots.setdefault(slot, dict(id=slot, display_name=display, default_material=default))
    # All example exporters provide POSITION bounds, including generated lightmapped props.
    scale = model.get("scale", 1.0)
    axes = [[point[i] * scale for point in bounds] for i in range(3)]
    return _definition(uid, list(map(min, axes)), list(map(max, axes)), list(slots.values()), ranges)


def _definition(uid, low, high, slots, ranges):
    return dict(uid=uid, aabb_min=low, aabb_max=high, slots=slots, levels=[dict(geometry=uid, ranges=ranges)],
                lod=dict(metric="distance", hysteresis_ratio=.1, preload_margin_ratio=.15, entry_lod=0, thresholds=[]))


def _mesh_toml(definition):
    lines = [f"{k} = {_literal(definition[k])}" for k in ("uid", "aabb_max", "aabb_min")]
    lines.extend(("", "[lod]"))
    lines.extend(f"{k} = {_literal(v)}" for k, v in sorted(definition["lod"].items()))
    for group in ("levels", "slots"):
        for row in definition[group]:
            lines.extend(("", f"[[{group}]]"))
            lines.extend(f"{k} = {_literal(v)}" for k, v in sorted(row.items()) if v is not None)
    return ("\n".join(lines) + "\n").encode("utf8")


class SceneMeshes:
    """Collect definitions once per export, sharing them across all material assignments."""

    def __init__(self, project):
        self.assets = project / "assets"
        self.definitions = {}
        self.sources = {}
        for uid, name in ((CUBE, "cube"), (PLANE, "plane"), (SPHERE, "sphere")):
            high = [.5, 0. if uid == PLANE else .5, .5]
            slot = dict(id="main", display_name=name, default_material=DEFAULT_MATERIAL)
            self.definitions[uid] = _definition(uid, [-v if v else 0. for v in high], high, [slot], ["main"])
        for meta in self.assets.rglob("*.glb.meta"):
            source = tomllib.loads(meta.read_text(encoding="utf8"))
            model = source.get("model", {})
            meshes = [s for s in model.get("sub_assets", []) if s["kind"] == "Mesh"]
            for sub in meshes or [dict(uid=source["uid"], source_index=0)]:
                uid = sub["uid"]
                if uid in self.sources or uid in self.definitions or str(UUID(uid)) != uid:
                    raise ValueError(f"{meta}: duplicate or invalid geometry UID {uid}")
                self.sources[uid] = (meta.with_suffix(""), sub["source_index"], model)

    def renderer(self, mesh, draw_materials, **fields):
        if mesh not in self.definitions:
            if mesh not in self.sources:
                raise ValueError(f"Missing generated geometry {mesh}")
            self.definitions[mesh] = _geometry(mesh, *self.sources[mesh])
        ranges = self.definitions[mesh]["levels"][0]["ranges"]
        assigned = {}
        for slot, material in zip(ranges, draw_materials, strict=True):
            if assigned.setdefault(slot, material) != material:
                raise ValueError(f"{mesh}: conflicting instance materials for slot {slot}")
        overrides = [dict(slot=k, material=v) for k, v in assigned.items() if v is not None]
        return dict(mesh=mesh, material_overrides=overrides, **fields)

    def write(self):
        folder = self.assets / "meshes"
        folder.mkdir(parents=True, exist_ok=True)
        for uid, definition in self.definitions.items():
            path = folder / f"{uid}.mesh.toml"
            data = _mesh_toml(definition)
            if not path.exists() or path.read_bytes() != data:
                path.write_bytes(data)


def _literal(value):
    if isinstance(value, dict):
        return "{ " + ", ".join(
            f"{json.dumps(key)} = {_literal(item)}" for key, item in value.items() if item is not None
        ) + " }"
    if isinstance(value, (list, tuple)):
        return "[" + ", ".join(map(_literal, value)) + "]"
    return json.dumps(value, ensure_ascii=False, allow_nan=False)


def encode(document):
    if (document["format"], document["kind"], document["version"]) not in {
        ("falx.ecs", "scene", 2), ("falx.ecs", "ui", 1)
    }:
        raise ValueError("Expected a falx.ecs v2 scene or v1 UI")
    lines = [f"{key} = {_literal(value)}" for key, value in document.items() if key != "entities"]
    if not document["entities"]:
        lines.append("entities = []")
    for row in document["entities"]:
        renderer = row["components"].get("falx.mesh_renderer", {})
        for key in ("lightmap", "reflection_plane"):
            if key in renderer:
                raise ValueError(f"Entity {row['id']}: embedded {key} requires migrate_cell_components.py")
        if {"materials", "lod_meshes", "draw_materials"}.intersection(renderer):
            raise ValueError(f"Entity {row['id']}: expected stable material_overrides")
        levels = row["components"].get("falx.lod", {}).get("levels", [])
        if any({"mesh", "materials"}.intersection(level) for level in levels):
            raise ValueError(f"Entity {row['id']}: LOD levels keep thresholds only")
        lines.extend(("", "[[entities]]", f'id = {row["id"]}', "[entities.components]"))
        for key, data in sorted(row["components"].items()):
            lines.append(f"{json.dumps(key)} = {_literal(data)}")
    return "\n".join(lines) + "\n"


def office_scene(project, uid, name, objects):
    """The generator assigns IDs when geometry is emitted. Derive local sibling order separately."""
    objects = list(objects)
    next_id = max((node["id"] for node in objects), default=0) + 1
    behavior = project / "gameplay/roam.rs"
    ui = project / "assets/ui/roam.ui.toml"
    if behavior.exists() and ui.exists():
        camera = next(node["id"] for node in objects if node.get("camera", {}).get("is_main"))
        behavior_id = tomllib.loads(behavior.with_suffix(".rs.meta").read_text(encoding="utf8"))["uid"]
        ui_id = tomllib.loads(ui.read_text(encoding="utf8"))["uid"]
        objects.append(dict(id=next_id, name="Tour UI", ui_document=dict(asset=ui_id)))
        binding = dict(key=1, enabled=True, behavior=behavior_id, overrides=dict(
            camera=dict(entity=camera, component="falx.camera"),
            tour_ui=dict(entity=next_id, component="falx.ui_document"),
            move_speed=1.65,
        ))
        objects.append(dict(id=next_id + 1, name="Tour Controller", behaviors=dict(bindings=[binding])))
        next_id += 2

    models = SceneMeshes(project)
    siblings = Counter()
    children = {}
    for raw in objects:
        node = raw.copy()
        entity_id = node.pop("id")
        parent = node.pop("parent", None)
        components = {
            "falx.name": dict(version=1, value=node.pop("name")),
            "falx.hierarchy": dict(version=1, parent=parent, order=siblings[parent]),
            "falx.transform": dict(version=1, translation=node.pop("position", [0.] * 3),
                                   rotation=node.pop("rotation", [0.] * 3),
                                   scale=node.pop("scale", [1.] * 3)),
            "falx.visibility": dict(version=1, value=node.pop("visible", True)),
        }
        siblings[parent] += 1
        for key, fields in node.items():
            if key == "mesh_renderer":
                fields = models.renderer(**fields)
            components["falx." + key] = dict(version=1, **fields)
        children.setdefault(parent, []).append(dict(id=entity_id, components=components))
    rows = []
    queue = children.pop(None, [])[::-1]
    while queue:
        row = queue.pop()
        rows.append(row)
        queue.extend(reversed(children.pop(row["id"], [])))
    if children:
        raise ValueError("Office generator produced a cycle or a missing parent")
    document = encode(dict(format="falx.ecs", version=2, kind="scene", uid=uid, name=name,
                           next_id=next_id, entities=rows))
    models.write()
    return document

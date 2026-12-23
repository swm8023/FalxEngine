"""Write the native component records produced by the office asset generators."""
from collections import Counter
import json
import tomllib


def _literal(value):
    if isinstance(value, dict):
        return "{ " + ", ".join(
            f"{json.dumps(key)} = {_literal(item)}" for key, item in value.items() if item is not None
        ) + " }"
    if isinstance(value, (list, tuple)):
        return "[" + ", ".join(map(_literal, value)) + "]"
    return json.dumps(value, ensure_ascii=False, allow_nan=False)


def encode(document):
    lines = [f"{key} = {_literal(value)}" for key, value in document.items() if key != "entities"]
    for row in document["entities"]:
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
    return encode(dict(format="falx.ecs", version=1, kind="scene", uid=uid, name=name,
                       next_id=next_id, entities=rows))

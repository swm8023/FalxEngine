"""Attach After the Rain's playable camera, passing car and practical lights.

Call install(scene, ids) once, after adding the shop and before office_scene().
The IDs come from the assembler, so artists can rename or reorder objects.
"""
from pathlib import Path
import tomllib

from common import uid

GAMEPLAY = Path(__file__).resolve().parents[3] / "examples/after-the-rain/gameplay"


def _behavior(name):
    return tomllib.loads((GAMEPLAY / f"{name}.rs.meta").read_text(encoding="utf8"))["uid"]


def _bind(node, behavior, **overrides):
    bindings = node.setdefault("behaviors", {}).setdefault("bindings", [])
    key = max((binding["key"] for binding in bindings), default=0) + 1
    bindings.append(dict(key=key, behavior=behavior, enabled=True, overrides=overrides))


def install(scene, ids):
    """Extend a raw ECS object list in place. The workshop may be absent."""
    nodes = {node["id"]: node for node in scene}
    camera = nodes.get(ids.get("camera"))
    if not camera or "camera" not in camera:
        raise ValueError("After the Rain needs ids['camera'] pointing at the main camera")
    if "director" in ids:
        raise ValueError("Director already installed")
    director = _behavior("director")
    practical = _behavior("practical")

    def add(key, name, **components):
        number = max(nodes) + 1
        ids[key] = number
        nodes[number] = dict(id=number, name=name, **components)
        scene.append(nodes[number])
        return nodes[number]

    # Neither a black spotlight nor Visibility(false) disables a shadow page.
    # Activate shadows only during a pass, and retain no baked contribution.
    refs = dict(camera=dict(entity=camera["id"], component="falx.camera"))
    for key, side, x in (("passing_left", "L", -.66), ("passing_right", "R", .66)):
        lamp = add(key, "Passing headlights • " + side, position=[x, 1.18, 4.84],
                   light=dict(kind="spot", color=[.84, .92, 1.], intensity=0., range=13.,
                              inner_cone=.094, outer_cone=.245, source_radius=.072,
                              cast_shadow=False, shadow_bias=.00065, baked_diffuse=0.))
        refs[key] = dict(entity=lamp["id"], component="falx.light")
    _bind(add("director", "Director"), director, **refs)

    # The moving panel shades the floor behind the opening. Keep the box
    # fixed in world space and only install it with the floor's shop-off bake.
    floor = uid("mesh/shop_floor")
    if "shop_door" in ids and any(
            mesh.get("mesh") == floor and mesh.get("lightmap", {}).get("dual_state")
            for node in scene if (mesh := node.get("mesh_renderer"))):
        region = add("door_occluder", "Doorway • sky occlusion", position=[2.375, 0., .95],
                     baked_light_occluder=dict(half_extents=[.375, .12, .77],
                                              feather_min=[0., .055, .14], feather_max=[.45, .055, .14],
                                              weight=0., lightmap_strength=.75, irradiance_strength=0., priority=0))
        _bind(region, practical, cue="door_occluder")

    # The shop circuit includes shop_spill through the spokes and both sill spots.
    # Only the shop's *_glow meshes have a filament at StandardLit slot 0.
    for key, entity in ids.items():
        node = nodes[entity]
        if key == "shop_door":
            _bind(node, practical, cue="door")
        elif key.startswith("shop_") and "light" in node:
            _bind(node, practical, cue="shop")
        elif key.startswith("shop_") and key.endswith("_glow") and "mesh_renderer" in node:
            _bind(node, practical, cue="bulb")
        elif key in ("bike_beam", "bike_stop"):
            # Store the lit state in the binding so the editor and Play both
            # start dark. Support importers that already zeroed the source.
            light = node["light"]
            power = light["intensity"] or (38. if key == "bike_beam" else .85)
            _bind(node, practical, cue="bike", power=power, shadows=light.get("cast_shadow", True))
            light.update(intensity=0., cast_shadow=False, baked_diffuse=0.)
        elif key in ("bike_headlamp", "bike_tail_lamp"):
            _bind(node, practical, cue="headlamp" if key == "bike_headlamp" else "tail")

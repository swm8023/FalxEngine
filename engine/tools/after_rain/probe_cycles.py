"""Apply the static lighting snapshot to the generic Blender probe bakers."""
import json
from pathlib import Path
import sys

import bpy

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parent))
from common import EXPORT, TOOLS, WORK
from lightmap_cycles import configure_static_scene


def main():
    rig = json.loads((WORK / "lights.json").read_text(encoding="utf8"))
    export = json.loads(EXPORT.read_text(encoding="utf8"))
    scene = bpy.context.scene
    tool = sys.argv.pop(sys.argv.index("--") + 1)
    # Match the lightmap bake, including transparent bulb/glass slots,
    # dynamic exclusions, BUMP-only geometry and the set of mixed lights.
    configure_static_scene(scene, rig, export, reflection_capture=tool == "reflections")
    scene.render.engine = "CYCLES"
    scene.render.use_simplify = True
    scene.render.use_persistent_data = True
    scene.cycles.texture_limit_render = "512"
    scene.cycles.use_light_tree = True
    scene.cycles.max_bounces = 7
    scene.cycles.diffuse_bounces = 4
    scene.cycles.glossy_bounces = 2
    scene.cycles.transmission_bounces = 4
    scene.cycles.caustics_reflective = False
    scene.cycles.caustics_refractive = False
    sys.path.insert(0, str(TOOLS))
    if tool == "irradiance":
        from bake_irradiance import main as run
    elif tool == "reflections":
        from bake_reflections import main as run
    else:
        raise ValueError(f"Unknown probe tool: {tool}")
    run()


if __name__ == "__main__":
    main()

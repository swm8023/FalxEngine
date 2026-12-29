"""Run with python -B engine/tools/after_rain/director_test.py from the repository root.

Exercise the generated ECS records in a real, headless Falx Play session. No
Blender, art import, GPU, or changes to the shared workspace manifest needed.
"""
import json
import math
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import tomllib
import unittest

from common import PROJECT, ROOT, TOOLS, WORK, uid

sys.path.insert(1, str(TOOLS))
from ecs_scene import CUBE, office_scene


def sample():
    objects, ids = [], {}

    def add(key, **data):
        # The assembler's IDs, not display names or list offsets, identify actors.
        ids[key] = len(objects) * 3 + 1
        objects.append(dict(id=ids[key], name=key.replace("_", " ").title(), **data))

    add("camera", camera=dict(eye=[-.88, 1.28, 4.62], look_at=[2.34, .70, -10.4],
                              near=.035, far=240., is_main=True, fov_y=.818))
    add("shop_door", position=[1.882, 0., 1.72], rotation=[0., math.radians(66), 0.])
    add("shop_spill", position=[3.93, 1.37, .47], rotation=[-.368, 1.753, 0.],
        light=dict(kind="spot", intensity=12., range=6., cast_shadow=True,
                   inner_cone=.404, outer_cone=math.radians(44)))
    for key, power in [("shop_pendant", 19.), ("shop_task", 5.), ("shop_fill", 3.),
                       ("shop_sill", 2.45), ("shop_sill_fill", 1.65),
                       ("security_light", 5.7), ("bike_beam", 36.), ("bike_stop", .9)]:
        add(key, light=dict(kind="spot", intensity=power, cast_shadow=key != "bike_stop"))
    for key in ("bike_headlamp", "bike_tail_lamp", "shop_pendant_glow", "shop_task_glow",
                "shop_fill_glow", "shop_sill_glow"):
        mat = "test/lens" if key.startswith("bike_") else "test/bulb"
        add(key, mesh_renderer=dict(mesh=CUBE, draw_materials=[uid(mat)]))
    return objects, ids


def install(objects, ids):
    import director
    director.install(objects, ids)
    # The director needs the source floor ID. The isolated Play fixture uses only built-in geometry.
    for node in objects:
        renderer = node.get("mesh_renderer")
        if renderer and "lightmap" in node:
            renderer.update(mesh=CUBE, draw_materials=[None])
    WORK.mkdir(exist_ok=True, parents=True)
    with tempfile.TemporaryDirectory(dir=WORK) as temporary:
        scene = office_scene(Path(temporary), uid("main"), "After the Rain", objects)
    return tomllib.loads(scene)["entities"]


class Installation(unittest.TestCase):
    def test_door_occluder_is_a_separate_unscaled_floor_region(self):
        objects, ids = sample()
        # Static receivers have no gameplay ID. The assembly may rename them.
        objects.append(dict(id=188, name="Renamed floor", mesh_renderer=dict(mesh=uid("mesh/shop_floor")),
                            lightmap=dict(texture=uid("lightmap/workshop"), uv_transform=[1., 1., 0., 0.],
                                          scale=2., dual_state=True)))
        rows = {r["id"]: r["components"] for r in install(objects, ids)}
        self.assertEqual(ids["director"], 191)
        self.assertEqual(ids["door_occluder"], 192)
        region = rows[ids["door_occluder"]]
        self.assertNotIn("parent", region["falx.hierarchy"])
        self.assertEqual(region["falx.transform"], dict(
            version=1, translation=[2.375, 0., .95], rotation=[0.] * 3, scale=[1.] * 3))
        self.assertEqual(region["falx.baked_light_occluder"], dict(
            version=1, half_extents=[.375, .12, .77], feather_min=[0., .055, .14],
            feather_max=[.45, .055, .14], weight=0., lightmap_strength=.75,
            irradiance_strength=0., priority=0))
        binding, = region["falx.behaviors"]["bindings"]
        door, = rows[ids["shop_door"]]["falx.behaviors"]["bindings"]
        self.assertEqual(binding["behavior"], door["behavior"])
        self.assertEqual(binding["overrides"], {"cue": "door_occluder"})
        self.assertEqual(door["overrides"], {"cue": "door"})

    def test_door_occlusion_requires_the_floor_alternate_and_a_hinge(self):
        for mesh, lightmap, hinge in [
            ("shop_floor", {}, True), ("shop_floor", {"dual_state": False}, True),
            ("shop_wall", {"dual_state": True}, True), ("shop_floor", {"dual_state": True}, False),
        ]:
            with self.subTest(mesh=mesh, lightmap=lightmap, hinge=hinge):
                objects, ids = sample()
                if not hinge:
                    ids.pop("shop_door")
                objects.append(dict(id=68, name="shop_floor", mesh_renderer=dict(mesh=uid("mesh/" + mesh)),
                                    lightmap=dict(texture=uid("lightmap/workshop"), uv_transform=[1., 1., 0., 0.],
                                                  scale=2., **lightmap)))
                rows = install(objects, ids)
                self.assertNotIn("door_occluder", ids)
                self.assertFalse(any("falx.baked_light_occluder" in row["components"] for row in rows))

    def test_alley_without_workshop_has_only_valid_references(self):
        objects, ids = sample()
        rows = install(objects[:1], {"camera": ids["camera"]})
        by_id = {r["id"]: r["components"] for r in rows}
        self.assertEqual(len(rows), len(by_id))
        self.assertEqual(sum("falx.light" in c for c in by_id.values()), 2)
        for row in by_id.values():
            for binding in row.get("falx.behaviors", {}).get("bindings", []):
                for value in binding["overrides"].values():
                    if isinstance(value, dict) and "component" in value:
                        self.assertIn(value["component"], by_id[value["entity"]])

    def test_dark_sources_do_not_reserve_shadow_pages(self):
        objects, ids = sample()
        rows = install(objects, ids)
        lights = [r["components"]["falx.light"] for r in rows if "falx.light" in r["components"]]
        dark = [light for light in lights if light["intensity"] == 0.]
        self.assertEqual(len(dark), 4)
        self.assertFalse(any(light["cast_shadow"] for light in dark))

    def test_missing_camera_fails_before_writing_a_broken_scene(self):
        with self.assertRaisesRegex(ValueError, "camera"):
            install([], {})

    def test_spill_switches_with_shop_without_changing_the_authored_cone(self):
        objects, ids = sample()
        rows = {r["id"]: r["components"] for r in install(objects, ids)}
        spill = rows[ids["shop_spill"]]
        self.assertAlmostEqual(math.degrees(spill["falx.light"]["outer_cone"]), 44.)
        self.assertTrue(spill["falx.light"]["cast_shadow"])
        bindings = spill["falx.behaviors"]["bindings"]
        self.assertEqual([b["overrides"] for b in bindings], [{"cue": "shop"}])

    def test_window_strip_is_an_optional_shop_light(self):
        objects, ids = sample()
        rows = {r["id"]: r["components"] for r in install(objects, ids)}
        self.assertNotIn("falx.behaviors", rows[ids["security_light"]])
        for actor, cue in (("shop_sill", "shop"), ("shop_sill_fill", "shop"), ("shop_sill_glow", "bulb")):
            bindings = rows[ids[actor]]["falx.behaviors"]["bindings"]
            self.assertEqual([b["overrides"]["cue"] for b in bindings], [cue])


def play():
    objects, ids = sample()
    rows = install(objects, ids)
    folder = ROOT / "build/verification/after-rain/play"
    folder.mkdir(parents=True, exist_ok=True)
    gameplay = PROJECT / "gameplay"
    with tempfile.TemporaryDirectory(dir=folder) as temporary:
        work = Path(temporary)
        scene = dict(name="Director test", lighting_path="deferred", post_process={}, entities=rows)
        (work / "scene.json").write_text(json.dumps(scene), encoding="utf8")
        # The same factory layout as falx-cli's generated project.rs.
        modules, cases, sources = [], [], []
        for name in ("director", "practical"):
            script = gameplay / (name + ".rs")
            meta = tomllib.loads(script.with_suffix(".rs.meta").read_text(encoding="utf8"))
            assert meta["kind"] == "behavior" and meta["importer_version"] == 2
            modules.append(f'#[path="{script.as_posix()}"] mod {name};')
            cases.append(f'"/gameplay/{name}" => Some(Box::new({name}::Behavior::default())),')
            sources.append(f'("{meta["uid"]}", "/gameplay/{name}", include_str!("{script.as_posix()}")),')
        project = work / "project.rs"
        project.write_text("\n".join([
            *modules,
            "pub fn create(name: &str) -> Option<Box<dyn falx_runtime::gameplay::GameplayHost>> {",
            "match name {", *cases, "_ => None, }}",
            "const SCRIPTS: &[(&str, &str, &str)] = &[", *sources, "];",
            'const SCENE: &[u8] = include_bytes!("scene.json");',
            f'#[path="{(gameplay / "director_tests.rs").as_posix()}"] mod after_rain;',
        ]), encoding="utf8")
        env = dict(os.environ, FALX_GAMEPLAY_SOURCE=str(project))
        subprocess.run(["cargo", "test", "--release", "--locked", "-p", "falx-gameplay",
                        "--lib", "after_rain", "--", "--nocapture"], cwd=ROOT, env=env, check=True)


if __name__ == "__main__":
    outcome = unittest.main(exit=False)
    if not outcome.result.wasSuccessful():
        raise SystemExit(1)
    play()

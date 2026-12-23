"""Regression checks for the lightmapped office's Android export."""
import shutil
import tempfile
import tomllib
import unittest
from pathlib import Path

import ue_office_mobile as mobile


class OfficeMobileTest(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.src = Path(tmp.name) / "source"
        self.out = Path(tmp.name) / "target"
        for folder in ("gameplay", "assets/scenes", "assets/materials"):
            (self.src / folder).mkdir(parents=True)
        shutil.copytree(mobile.PROJECT / "mobile", self.src / "mobile")
        (self.src / "project.toml").write_text('name = "office"\n', encoding="utf8")
        self.scene = Path("assets/scenes/main.scene.toml")
        from ecs_scene import office_scene
        shutil.copytree(mobile.PROJECT / "gameplay", self.src / "gameplay", dirs_exist_ok=True)
        shutil.copytree(mobile.PROJECT / "assets/ui", self.src / "assets/ui")
        mesh = dict(cast_shadow=True, reflection_plane=[0., 1., 0., 0.], lightmap=dict(scale=2.0))
        nodes = [
            dict(id=1, name="Office", camera=dict(is_main=True)),
            dict(id=2, name="Sunlight", light=dict(kind="directional", cast_shadow=True)),
            dict(id=3, name="Lamp", light=dict(kind="point", cast_shadow=True)),
            dict(id=4, name="Caster", mesh_renderer=mesh),
            dict(id=5, name="Desk", mesh_renderer=dict(cast_shadow=False)),
        ]
        document = office_scene(self.src, "e8784d57-17c9-5250-b7a8-fceb614b8e20", "Office", nodes)
        (self.src / self.scene).write_text(document, encoding="utf8")

    def test_sun_casters_and_gameplay_survive_without_point_shadow_cubes(self):
        mobile.prepare(self.src, self.out)
        scene = tomllib.loads((self.out / self.scene).read_text(encoding="utf8"))
        rows = [row["components"] for row in scene["entities"]]
        self.assertEqual(scene["next_id"], 8)
        self.assertEqual(rows[5]["falx.ui_document"]["asset"], "cb29f87f-778f-5db3-926b-d1d079a70741")
        binding = rows[6]["falx.behaviors"]["bindings"][0]
        self.assertEqual(binding["behavior"], "887d3d2a-4347-5954-8e18-916bf9cce0c3")
        self.assertEqual(binding["overrides"]["tour_ui"]["entity"], 6)
        self.assertEqual(binding["overrides"]["camera"]["entity"], 1)
        self.assertEqual(binding["overrides"]["move_speed"], 1.65)
        sun, point, caster, other = rows[1:5]
        self.assertTrue(sun["falx.light"]["cast_shadow"])
        self.assertFalse(point["falx.light"]["cast_shadow"])
        self.assertTrue(caster["falx.mesh_renderer"]["cast_shadow"])
        self.assertFalse(other["falx.mesh_renderer"]["cast_shadow"])
        self.assertNotIn("reflection_plane", caster["falx.mesh_renderer"])
        self.assertEqual(caster["falx.mesh_renderer"]["lightmap"]["scale"], 2.0)

    def test_keep_material_inputs_and_limit_only_android_texture_size(self):
        path = Path("assets/materials/wood.material.toml")
        (self.src / path).write_text("""
normal_texture = "grain"
metallic_roughness_texture = "orm"
occlusion_texture = "orm"
clearcoat = 0.17
[detail]
texture = "fine"
""", encoding="utf8")
        meta = Path("assets/grain.png.meta")
        (self.src / meta).write_text("""
[texture]
texture_type = "normal"
[texture.platforms.pc]
format = "bc5_rg_unorm"
[texture.platforms.android]
format = "astc4x4_unorm"
""", encoding="utf8")
        mobile.prepare(self.src, self.out)
        material = tomllib.loads((self.out / path).read_text(encoding="utf8"))
        shader = tomllib.loads((self.out / "assets/office.shader.toml").read_text(encoding="utf8"))
        self.assertEqual(material.pop("shader"), shader["uid"])
        self.assertEqual(material, tomllib.loads((self.src / path).read_text(encoding="utf8")))
        platforms = tomllib.loads((self.out / meta).read_text(encoding="utf8"))["texture"]["platforms"]
        self.assertEqual(platforms["pc"], {"format": "bc5_rg_unorm"})
        self.assertEqual(platforms["android"]["format"], "rgba8_unorm")
        self.assertLessEqual(platforms["android"]["max_size"], 512)

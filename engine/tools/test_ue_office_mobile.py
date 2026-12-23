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
        for folder in ("scripts", "assets/scenes", "assets/materials"):
            (self.src / folder).mkdir(parents=True)
        shutil.copytree(mobile.PROJECT / "mobile", self.src / "mobile")
        (self.src / "project.toml").write_text('name = "office"\n', encoding="utf8")
        self.scene = Path("assets/scenes/main.scene.toml")
        (self.src / self.scene).write_text("""
[gameplay]
initial_ui = "hud"
[[entities]]
[entities.light]
kind = "directional"
cast_shadow = true
[[entities]]
[entities.light]
kind = "point"
cast_shadow = true
[[entities]]
[entities.mesh_renderer]
cast_shadow = true
reflection_plane = [0.0, 1.0, 0.0, 0.0]
[entities.mesh_renderer.lightmap]
scale = 2.0
[[entities]]
[entities.mesh_renderer]
cast_shadow = false
""", encoding="utf8")

    def test_sun_casters_and_gameplay_survive_without_point_shadow_cubes(self):
        mobile.prepare(self.src, self.out)
        scene = tomllib.loads((self.out / self.scene).read_text(encoding="utf8"))
        self.assertEqual(scene["gameplay"], {"initial_ui": "hud"})
        sun, point, caster, other = scene["entities"]
        self.assertTrue(sun["light"]["cast_shadow"])
        self.assertFalse(point["light"]["cast_shadow"])
        self.assertTrue(caster["mesh_renderer"]["cast_shadow"])
        self.assertFalse(other["mesh_renderer"]["cast_shadow"])
        self.assertNotIn("reflection_plane", caster["mesh_renderer"])
        self.assertEqual(caster["mesh_renderer"]["lightmap"]["scale"], 2.0)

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

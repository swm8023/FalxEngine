"""Regression checks for the lightmapped office's Android export."""
import shutil
import tempfile
import tomllib
import unittest
from pathlib import Path

import ue_office_mobile as mobile
from ecs_scene import CUBE, DEFAULT_MATERIAL, office_scene


class OfficeMobileTest(unittest.TestCase):
    def setUp(self):
        work = Path(__file__).resolve().parents[2] / "build/verification/ecs-cell-layout"
        work.mkdir(parents=True, exist_ok=True)
        tmp = tempfile.TemporaryDirectory(dir=work)
        self.addCleanup(tmp.cleanup)
        self.src = Path(tmp.name) / "source"
        self.out = Path(tmp.name) / "target"
        for folder in ("gameplay", "assets/scenes", "assets/materials"):
            (self.src / folder).mkdir(parents=True)
        shutil.copytree(mobile.PROJECT / "mobile", self.src / "mobile")
        (self.src / "project.toml").write_text('name = "office"\n', encoding="utf8")
        self.scene = Path("assets/scenes/main.scene.toml")
        shutil.copytree(mobile.PROJECT / "gameplay", self.src / "gameplay", dirs_exist_ok=True)
        shutil.copytree(mobile.PROJECT / "assets/ui", self.src / "assets/ui")
        mesh = dict(mesh=CUBE, draw_materials=[DEFAULT_MATERIAL], cast_shadow=True)
        chart = dict(texture="08920ca5-384a-5a5a-ad0a-d575360706d1", uv_transform=[.5, 1., .25, 0.],
                     scale=2., dual_state=False)
        nodes = [
            dict(id=1, name="Office", camera=dict(is_main=True)),
            dict(id=2, name="Sunlight", light=dict(kind="directional", cast_shadow=True)),
            dict(id=3, name="Lamp", light=dict(kind="point", cast_shadow=True)),
            dict(id=4, name="Caster", mesh_renderer=mesh, lightmap=chart,
                 planar_reflection=dict(plane=[0., 1., 0., -.375])),
            dict(id=5, name="Desk", mesh_renderer=dict(mesh=CUBE, draw_materials=[None], cast_shadow=False)),
        ]
        document = office_scene(self.src, "e8784d57-17c9-5250-b7a8-fceb614b8e20", "Office", nodes)
        (self.src / self.scene).write_text(document, encoding="utf8")

    def test_sun_casters_and_gameplay_survive_without_point_shadow_cubes(self):
        original = (self.src / self.scene).read_bytes()
        mobile.prepare(self.src, self.out)
        second = self.out.with_name("second")
        mobile.prepare(self.src, second)
        self.assertEqual((self.out / self.scene).read_bytes(), (second / self.scene).read_bytes())
        self.assertEqual((self.src / self.scene).read_bytes(), original)
        scene = tomllib.loads((self.out / self.scene).read_text(encoding="utf8"))
        self.assertEqual(scene["version"], 2)
        self.assertTrue((self.out / f"assets/meshes/{CUBE}.mesh.toml").is_file())
        rows = [row["components"] for row in scene["entities"]]
        self.assertEqual(scene["next_id"], 8)
        self.assertEqual(rows[5]["falx.ui_document"]["asset"], "cb29f87f-778f-5db3-926b-d1d079a70741")
        binding = rows[6]["falx.behaviors"]["bindings"][0]
        self.assertEqual(binding["behavior"], "887d3d2a-4347-5954-8e18-916bf9cce0c3")
        self.assertEqual(binding["overrides"]["tour_ui"]["entity"], 6)
        self.assertEqual(binding["overrides"]["camera"]["entity"], 1)
        self.assertEqual(binding["overrides"]["move_speed"], 1.65)
        sun, point, caster, other = rows[1:5]
        self.assertEqual(caster["falx.mesh_renderer"]["material_overrides"],
                         [dict(slot="main", material=DEFAULT_MATERIAL)])
        self.assertEqual(other["falx.mesh_renderer"]["material_overrides"], [])
        self.assertTrue(sun["falx.light"]["cast_shadow"])
        self.assertFalse(point["falx.light"]["cast_shadow"])
        self.assertTrue(caster["falx.mesh_renderer"]["cast_shadow"])
        self.assertFalse(other["falx.mesh_renderer"]["cast_shadow"])
        source = tomllib.loads(original.decode())["entities"][3]["components"]
        self.assertNotIn("falx.planar_reflection", caster)
        self.assertEqual(caster["falx.lightmap"], source["falx.lightmap"])
        self.assertNotIn("falx.lightmap", other)

    def test_old_scene_rejected_before_copy(self):
        scene = self.src / self.scene
        scene.write_text(scene.read_text("utf8").replace("version = 2", "version = 1", 1), encoding="utf8")
        with self.assertRaisesRegex(ValueError, "v2 scene"):
            mobile.prepare(self.src, self.out)
        self.assertFalse(self.out.exists())

    def test_keep_material_inputs_and_limit_only_android_texture_size(self):
        wood = Path("assets/materials/wood.material.toml")
        (self.src / wood).write_text(
            f'''schema_version = 2
uid = "11111111-1111-4111-8111-111111111111"
shader = "{mobile.BUILTIN_LIT_UID}"

[keywords]
AO_SOURCE = 1
SHADING_MODEL = 2
USE_DETAIL_MAP = true
USE_MR_MAP = true
USE_NORMAL_MAP = true

[params]
coat_weight = {{ type = "f32", value = 0.17 }}

[textures]
detail_map = "fine"
metallic_roughness_map = "orm"
normal_map = "grain"
''',
            encoding="utf8",
        )
        glass = Path("assets/materials/glass.material.toml")
        (self.src / glass).write_text(
            f'''schema_version = 2
uid = "22222222-2222-4222-8222-222222222222"
shader = "{mobile.BUILTIN_LIT_UID}"

[keywords]
USE_TRANSMISSION = true

[params]
base_color = {{ type = "vec4", value = [0.9, 0.95, 0.96, 1.0] }}
ior = {{ type = "f32", value = 1.52 }}
optics_params = {{ type = "vec4", value = [0.02, 0.03, 0.5, 0.01] }}
transmission = {{ type = "f32", value = 1.0 }}

[render_state]
blend = "blend"
depth_write = false
''',
            encoding="utf8",
        )
        textured_glass = Path("assets/materials/textured_glass.material.toml")
        (self.src / textured_glass).write_text(
            f'''schema_version = 2
uid = "33333333-3333-4333-8333-333333333333"
shader = "{mobile.BUILTIN_LIT_UID}"

[keywords]
AO_SOURCE = 1
USE_BASE_COLOR_MAP = true
USE_TRANSMISSION = true

[params]
ior = {{ type = "f32", value = 1.52 }}
roughness = {{ type = "f32", value = 0.4 }}
transmission = {{ type = "f32", value = 0.81 }}

[render_state]
blend = "blend"
depth_write = false
''',
            encoding="utf8",
        )
        meta = Path("assets/grain.png.meta")
        (self.src / meta).write_text("""
[texture]
texture_type = "normal"
[texture.platforms.pc]
format = "bc5_rg_unorm"
[texture.platforms.android]
format = "astc4x4_unorm"
""", encoding="utf8")
        inline_meta = Path("assets/emissive.png.meta")
        (self.src / inline_meta).write_text("""
[texture]
texture_type = "grayscale"
[texture.platforms]
android = { format = "astc4x4_unorm" }
pc = { format = "bc7_rgba_unorm" }
web = { format = "rgba8_unorm" }
""", encoding="utf8")
        mobile.prepare(self.src, self.out)
        shader = tomllib.loads((self.out / "assets/office.shader.toml").read_text(encoding="utf8"))

        wood_mat = tomllib.loads((self.out / wood).read_text(encoding="utf8"))
        self.assertEqual(wood_mat["shader"], shader["uid"])
        self.assertEqual(wood_mat["keywords"]["AO_SOURCE"], 1)
        self.assertNotIn("SHADING_MODEL", wood_mat["keywords"])
        self.assertEqual(wood_mat["params"]["coat_weight"]["value"], 0.17)
        self.assertEqual(wood_mat["textures"]["normal_map"], "grain")

        glass_mat = tomllib.loads((self.out / glass).read_text(encoding="utf8"))
        self.assertEqual(glass_mat["shader"], shader["uid"])
        self.assertNotIn("USE_TRANSMISSION", glass_mat.get("keywords", {}))
        self.assertNotIn("transmission", glass_mat["params"])
        self.assertNotIn("optics_params", glass_mat["params"])
        self.assertNotIn("ior", glass_mat["params"])
        self.assertAlmostEqual(glass_mat["params"]["base_color"]["value"][3], 0.16)

        tglass_mat = tomllib.loads((self.out / textured_glass).read_text(encoding="utf8"))
        self.assertEqual(tglass_mat["shader"], shader["uid"])
        self.assertEqual(tglass_mat["keywords"]["AO_SOURCE"], 1)
        self.assertNotIn("USE_TRANSMISSION", tglass_mat.get("keywords", {}))
        self.assertNotIn("transmission", tglass_mat["params"])
        self.assertNotIn("ior", tglass_mat["params"])
        self.assertEqual(tglass_mat["params"]["base_color"]["value"], [1.0, 1.0, 1.0, 0.16])

        platforms = tomllib.loads((self.out / meta).read_text(encoding="utf8"))["texture"]["platforms"]
        self.assertEqual(platforms["pc"], {"format": "bc5_rg_unorm"})
        self.assertEqual(platforms["android"]["format"], "rgba8_unorm")
        self.assertLessEqual(platforms["android"]["max_size"], 512)

        inline_platforms = tomllib.loads((self.out / inline_meta).read_text(encoding="utf8"))["texture"]["platforms"]
        self.assertEqual(inline_platforms["pc"], {"format": "bc7_rgba_unorm"})
        self.assertEqual(inline_platforms["web"], {"format": "rgba8_unorm"})
        self.assertEqual(inline_platforms["android"], {"format": "rgba8_unorm", "max_size": 512})


if __name__ == "__main__":
    unittest.main()

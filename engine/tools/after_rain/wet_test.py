"""Run with python -B engine/tools/after_rain/wet_test.py."""
from pathlib import Path
from tempfile import TemporaryDirectory
import tomllib
import unittest

import numpy as np

from common import ASSETS, ROOT, uid, write
import wet
from wet_far import far_puddles


class PuddleMaterial(unittest.TestCase):
    def setUp(self):
        root = ROOT / "build/verification/after-rain/wet"
        root.mkdir(parents=True, exist_ok=True)
        work = TemporaryDirectory(dir=root)
        self.addCleanup(work.cleanup)
        self.assets = Path(work.name)
        self.material = self.assets / "materials/rain/puddle.material.toml"

    def generate(self, **kwargs):
        asset = wet.generate(assets=self.assets, **kwargs)
        doc = tomllib.loads(self.material.read_text(encoding="utf8"))
        self.assertEqual(asset, doc["uid"])
        return doc

    def test_quality_changes_preserve_the_mesh_binding(self):
        shader = ASSETS / "shaders/wet_puddle.shader.toml"
        manifest = tomllib.loads(shader.read_text(encoding="utf8"))
        self.assertTrue((shader.parent / manifest["source"]).is_file())
        for name, value in (("still", 0), ("drip", 1), ("full", 2)):
            with self.subTest(quality=name):
                doc = self.generate(quality=name, at=(-0.2, 0.8), runoff_at=(1.1, 0.6))
                self.assertEqual(doc["uid"], uid("material:rain/puddle"))
                self.assertEqual(doc["shader"], manifest["uid"])
                self.assertEqual(doc["keywords"]["RIPPLE_QUALITY"], value)
                self.assertEqual(doc["params"]["drip"]["value"][:2], [-0.2, 0.8])
                self.assertEqual(doc["params"]["runoff"]["value"][:2], [1.1, 0.6])
                self.assertEqual(doc["render_state"], dict(blend="blend", cull="back", depth_write=False))

    def test_default_drops_have_room_to_decay(self):
        params = self.generate()["params"]
        duration = params["radius"]["value"] / params["speed"]["value"]
        self.assertGreater(params["capillary_slope"]["value"], 0.)
        for key, point in (("drip", wet.DRIP_XZ), ("runoff", wet.RUNOFF_XZ)):
            x, z, period, spread = params[key]["value"]
            self.assertEqual((x, z), point)
            self.assertGreater(period, duration)
            self.assertGreater(spread, 0.)
            self.assertLess(spread, params["radius"]["value"])

    def test_regeneration_picks_up_the_asphalt_and_drops_stale_bindings(self):
        road = self.assets / "materials/alley/floor_01_main_02.material.toml"
        texture = self.assets / "textures/alley/asphalt_base.png"
        asphalt = uid("texture/asphalt_base")
        write(road, f'[textures]\nbase_color_map = "{asphalt}"\n'
              '[params]\nbase_color = { type = "vec4", value = [0.83, 0.9, 0.95, 1.0] }\n')
        self.assertNotIn("textures", self.generate())
        # The generator only needs the asset path. No image import is involved.
        write(texture, b"")
        doc = self.generate()
        self.assertEqual(doc["textures"], {"bed_map": asphalt})
        self.assertTrue(doc["keywords"]["USE_BED_MAP"])
        self.assertEqual(doc["params"]["bed_color"]["value"], [0.83, 0.9, 0.95, 1.0])
        write(road, f'[textures]\nbase_color_map = "{uid("other")}"\n')
        preview = self.generate()
        self.assertNotIn("textures", preview)
        self.assertFalse(preview["keywords"].get("USE_BED_MAP", False))

    def test_regeneration_leaves_unowned_materials_alone(self):
        other = uid("another/material")
        for content, reason in (
            (f'uid = "{other}"\n'.encode(), other),
            (b'schema_version = 2\n', "Missing material UID"),
            (b'uid = 17\n', "Invalid material UID"),
            (b'uid = "not-a-uid"\n', "Invalid material UID"),
            (b'uid = "00000000-0000-0000-0000-000000000000"\n', "Invalid material UID"),
            (f'uid = "{wet.PUDDLE.replace("-", "")}"\n'.encode(), "Invalid material UID"),
            (b'uid = "broken', "Invalid material TOML"),
            (b'\xff\xfe', "Invalid material TOML"),
        ):
            with self.subTest(content=content):
                write(self.material, content)
                with self.assertRaises(ValueError) as error:
                    wet.generate(assets=self.assets)
                self.assertEqual(self.material.read_bytes(), content)
                self.assertIn(str(self.material), str(error.exception))
                self.assertIn(reason, str(error.exception))

    def test_owned_material_regenerates_and_normalizes_uid_case(self):
        self.generate()
        expected = self.material.read_bytes()
        for existing in (wet.PUDDLE, wet.PUDDLE.upper()):
            with self.subTest(existing=existing):
                write(self.material, f'uid = "{existing}"\n')
                self.generate()
                self.assertEqual(self.material.read_bytes(), expected)


class FarWater(unittest.TestCase):
    def test_three_drainage_levels_and_separate_patches(self):
        # Step up from the channel onto a sloping shoulder and level apron.
        x, y = np.meshgrid(np.linspace(-1.5, 1.8, 67), np.linspace(4., 13., 181))
        z = np.where(y < 5.6, -.125, np.where(y < 6.6, -.055, -.040))
        road = np.stack((x, y, z), axis=2).reshape(-1, 3)
        grid = np.arange(len(road)).reshape(x.shape)
        a, b = grid[:-1, :-1].ravel(), grid[:-1, 1:].ravel()
        c, d = grid[1:, :-1].ravel(), grid[1:, 1:].ravel()
        index = np.vstack([np.stack((a, b, c), axis=1), np.stack((c, b, d), axis=1)])
        layers = far_puddles(road, index)
        self.assertEqual([level for level, mesh in layers], [-.111, -.049, -.03175])
        occupied = set()
        for level, (points, _, uv, faces, depth) in layers:
            wet = {tuple(v) for v in uv[depth[:, 0] > 0.]}
            self.assertTrue(wet)
            self.assertTrue(occupied.isdisjoint(wet))
            occupied.update(wet)
            self.assertLess(uv[:, 1].max(), -4.15)
            a, b, c = points[faces].transpose(1, 0, 2)
            self.assertTrue((np.cross(b - a, c - a)[:, 1] > 0).all())

    def test_flat_apron_has_a_contact_edge_and_no_extra_water_levels(self):
        # A level, 5 cm grid around the threshold lamp on the courtyard apron.
        x, y = np.meshgrid(np.linspace(-.3, 1., 27), np.linspace(11., 13., 41))
        road = np.stack((x, y, np.full_like(x, -.04)), axis=2).reshape(-1, 3)
        grid = np.arange(len(road)).reshape(x.shape)
        a, b = grid[:-1, :-1].ravel(), grid[:-1, 1:].ravel()
        c, d = grid[1:, :-1].ravel(), grid[1:, 1:].ravel()
        index = np.vstack([np.stack((a, b, c), axis=1), np.stack((c, b, d), axis=1)])
        [(level, (p, normal, uv, faces, depth))] = far_puddles(road, index)
        np.testing.assert_array_equal(uv, p[:, [0, 2]])
        np.testing.assert_array_equal(normal[:, 1], 1.)
        np.testing.assert_allclose(p[:, 1] + level, -.04 + depth[:, 1] * .04, atol=1e-7)
        np.testing.assert_allclose(depth[:, 0] * .015, depth[:, 1] * .04, atol=1e-7)
        self.assertTrue((depth[:, 1] == 0).any())
        self.assertTrue((p[:, 1] <= 1e-6).all())
        self.assertGreater(depth[np.argmin(np.linalg.norm(uv - [.35, -12.46], axis=1)), 1], .07)
        a, b, c = p[faces].transpose(1, 0, 2)
        self.assertTrue((np.cross(b - a, c - a)[:, 1] > 0).all())
        self.assertFalse(far_puddles(road + [0., 0., .01], index))


if __name__ == "__main__":
    unittest.main()

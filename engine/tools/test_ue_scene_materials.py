"""Offline material conversion checks with synthetic source textures."""
import tempfile
import tomllib
import unittest
from pathlib import Path

from PIL import Image

from ue_scene_materials import convert_materials


class SceneMaterialTests(unittest.TestCase):
    def test_ceiling_lamp_uses_linear_orm_alpha_for_emission(self):
        with tempfile.TemporaryDirectory() as tmp:
            raw = Path(tmp)
            assets = raw / "assets"
            Image.new("RGBA", (4, 4), (255, 128, 0, 47)).save(raw / "fixture.png")
            material = dict(name="MI_Beckland_FlowerShop01a_Light01a",
                            textures={"ORM": "fixture.png"},
                            vectors={"Emissive Color": [1, .5, .25, 1]})
            convert_materials(raw, assets, {"lamp": material})
            mat = tomllib.loads(next(assets.rglob("*.material.toml")).read_text())
            self.assertEqual(mat["emissive_factor"], [1, .5, .25])
            path = next(assets.rglob("*_emission_mask_*.png.meta"))
            meta = tomllib.loads(path.read_text())
            self.assertEqual(meta["uid"], mat["emissive_texture"])
            self.assertEqual(meta["texture"]["color_space"], "linear")
            with Image.open(path.with_suffix("")) as image:
                self.assertEqual(image.getpixel((0, 0)), (47, 47, 47))

    def test_material_identity_channels_and_sampling(self):
        with tempfile.TemporaryDirectory() as tmp:
            raw = Path(tmp)
            assets = raw / "assets"
            Image.new("RGBA", (1024, 128), (40, 80, 120, 0)).save(raw / "a.png")
            Image.new("RGB", (16, 16), (128, 170, 0)).save(raw / "n.tga")
            Image.new("RGB", (16, 16), (7, 97, 215)).save(raw / "m.png")
            materials = {
                "/A.Jar": dict(name="Jar", textures={"Albedo": "a.png", "Normal": "n.tga", "ORM": "m.png"},
                               blend="BLEND_Masked", two_sided=True, vectors={"Color Tint A": [.7, .8, .9, 0]}),
                "/B.Jar": dict(name="Jar", textures={"D": "a.png", "MRA": "m.png"},
                               scalars={"RoughnessMin": .2, "RoughnessMax": .8}),
            }
            ids = convert_materials(raw, assets, materials)
            self.assertNotEqual(ids["/A.Jar"], ids["/B.Jar"])
            records = {}
            for path in [*assets.rglob("*.toml"), *assets.rglob("*.meta")]:
                record = tomllib.loads(path.read_text())
                records[record["uid"]] = (record, path)
            a, b = (records[uid][0] for uid in ids.values())
            self.assertEqual(a["base_color_texture"], b["base_color_texture"])
            self.assertEqual(a["base_color"], [.7, .8, .9, 1])
            self.assertEqual(a["alpha_mode"], "mask")
            self.assertTrue(a["double_sided"])

            def sample(uid, space):
                meta, path = records[uid]
                self.assertEqual(meta["texture"]["color_space"], space)
                with Image.open(path.with_suffix("")) as image:
                    return image.getpixel((0, 0)), image.size

            self.assertEqual(sample(a["base_color_texture"], "srgb"), ((40, 80, 120, 0), (512, 64)))
            self.assertEqual(sample(a["normal_texture"], "linear")[0], (128, 85, 248))
            self.assertEqual(sample(a["metallic_roughness_texture"], "linear")[0], (7, 97, 215))
            self.assertEqual(sample(b["metallic_roughness_texture"], "linear")[0], (215, 109, 7))

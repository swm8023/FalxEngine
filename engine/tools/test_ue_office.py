"""Offline import invariants, no game data required."""
import json
import math
from pathlib import Path
import tempfile
import tomllib
import unittest
from unittest.mock import patch

import numpy as np
from PIL import Image

import ue_import_office as office
import ue_office_occlusion as occlusion


class OfficeTests(unittest.TestCase):
    def test_office_profile_replaces_baked_contacts_only_when_requested(self):
        with tempfile.TemporaryDirectory() as tmp:
            raw = Path(tmp)
            project = raw / "office"
            scene = dict(source="sample", meshes={"desk": {}}, lights=[{}], effects=[])
            (raw / "scene.json").write_text(json.dumps(scene), encoding="utf8")
            settings = project / "settings/render.toml"
            with (patch.object(office, "RAW", raw), patch.object(office, "PROJECT", project),
                  patch.object(office, "model_slots", return_value=({}, {})),
                  patch("ue_scene_materials.convert_materials", return_value={}) as remap,
                  patch.object(office, "models"), patch.object(office, "room_probe"),
                  patch.object(office, "lighting"), patch.object(office, "place"),
                  patch.object(occlusion, "bake") as bake):
                with patch("sys.argv", ["ue_import_office.py"]):
                    office.main()
                self.assertNotIn("post_process", tomllib.loads(settings.read_text()))
                bake.assert_called_once()
                with patch("sys.argv", ["ue_import_office.py", "--post-process"]):
                    office.main()
                profile = tomllib.loads(settings.read_text())["post_process"]
                self.assertTrue(profile["ao"] and profile["taa"])
                self.assertEqual(profile["exposure_mode"], "manual")
                self.assertEqual(len(profile["contrast"]), 4)
                self.assertEqual(remap.call_count, 2)
                bake.assert_called_once()
                with (patch("sys.argv", ["ue_import_office.py", "--scene-only", "--post-process"]),
                      patch("sys.stderr"), self.assertRaises(SystemExit) as err):
                    office.main()
                self.assertEqual(err.exception.code, 2)

    def test_ue_cm_and_mirrored_scale(self):
        position, rotation, scale = office.to_falx(dict(
            p=[150, 100, 300], s=[-2, 3, 4], q=[0, 0, 2**-.5, 2**-.5]))
        self.assertEqual(position, [1.5, 3, 1])
        self.assertEqual(scale, [-2, 4, 3])
        self.assertAlmostEqual(rotation[1], -math.pi/2)
        self.assertAlmostEqual(rotation[0], 0)

    def test_camera_matches_ue_forward_and_fov(self):
        cam = office.camera([0, 0, 100], 0, 90)
        self.assertEqual(cam["eye"], [0, 1, 0])
        self.assertAlmostEqual(cam["look_at"][0], 0)
        self.assertGreater(cam["look_at"][2], 0)
        self.assertAlmostEqual(math.tan(cam["fov_y"]/2)*16/9, math.tan(math.radians(40)))

    def test_component_material_overrides_follow_primitive_order(self):
        slots = ["/A.A", "/B.B", "/C.C"]
        info = {"slots": slots}
        gltf = {"materials": [{"name": "C"}, {"name": "A"}],
                "meshes": [{"primitives": [{"material": 0}, {"material": 1}]}]}
        self.assertEqual(office.slot_order(info, gltf), [2, 0])

    def test_lod0_and_mirrored_override_texture_requirements(self):
        gltf = dict(materials=[dict(name="Wood")],
                    meshes=[dict(primitives=[dict(material=0)])])
        data = dict(
            meshes={"Desk": dict(file="desk.glb", slots=["Wood", "Billboard"])},
            components=[dict(mesh="Desk", materials=["Paint"],
                             transforms=[dict(s=[1, 1, 1]), dict(s=[-1, 1, 1])])],
            materials={"Wood": dict(textures={}), "Paint": dict(textures={"D": "paint.png"}),
                       "Billboard": dict(textures={"D": "lod.png"})},
            errors=["lod.png: export failed"])
        with tempfile.TemporaryDirectory() as tmp, patch.object(office, "RAW", Path(tmp)), \
                patch.object(office, "glb_header", return_value=gltf):
            with self.assertRaisesRegex(ValueError, "paint[.]png"):
                office.model_slots(data)
            (Path(tmp) / "paint.png").touch()
            orders, used = office.model_slots(data)
        self.assertEqual(orders, {"Desk": [0]})
        self.assertEqual(set(used), {"Wood", "Paint"})
        self.assertTrue(used["Paint"]["two_sided"])

    def test_mirrored_rug_contact_follows_uv_and_replaces_occlusion(self):
        rug = "Rug.SM_Carpet001"
        indices = np.array([[0, 1, 2]])
        uv = np.array([[0., 0.], [1., 0.], [0., 1.]])
        surface = np.array([[0., 0., 0.], [1., 0., 0.], [0., 0., 1.]])
        caster = np.array([[.65, .05, .45], [.85, .05, .45], [.85, .05, .65]])
        meshes = {rug: dict(file="rug"), "Table": dict(file="table")}
        components = [dict(mesh=key, visible=True, hidden=False, shadow=True,
                           materials=["Fabric"], transforms=[key]) for key in meshes]
        poses = {rug: ([1, 0, 0], [0, 0, 0], [-1, 1, 1]),
                 "Table": ([0, 0, 0], [0, 0, 0], [1, 1, 1])}
        with tempfile.TemporaryDirectory() as tmp, patch.object(
                occlusion, "geometry", side_effect=[[(surface, indices, uv)], [(caster, indices, None)]]):
            root = Path(tmp)
            (root / "materials").mkdir()
            (root / "textures").mkdir()
            material = root / "materials/fabric.material.toml"
            fabric = office.uid("Fabric")
            material.write_text(f'uid = "{fabric}"\nocclusion_texture = "old"\n')
            occlusion.bake(root, root, dict(meshes=meshes, components=components),
                           {"Fabric": fabric}, poses.get, office.uid)
            meta = tomllib.loads(material.read_text())
            contact = f"contact_{fabric[:8]}"
            self.assertEqual(meta["occlusion_texture"], office.uid(contact))
            with Image.open(root / f"textures/{contact}.png") as ao:
                def brightness(u, v):
                    return ao.getpixel((int(u * ao.width), int(v * ao.height)))[0]

                self.assertLess(brightness(.2, .5), 100)
                self.assertEqual(brightness(.8, .5), 255)
                self.assertEqual(brightness(.5, .2), 255)

    def test_lighting_filters_platform_duplicates_before_eight_light_limit(self):
        def fixture(label, x, intensity):
            return dict(label=label, kind="PointLightComponent", visible=True, hidden=False,
                        p=[x, 0, 0], q=[0, 0, 0, 1], intensity=intensity, color=[255]*3,
                        radius=200, inner=None, outer=None)

        lights = [fixture("Weak", 0, 90), fixture("Strong", 1, 100),
                  fixture("Mobile_Lamp", 0, 500), dict(fixture("Hidden", 2000, 400), hidden=True)]
        lights.extend(fixture(f"Lamp{i}", 100*i, 80-i) for i in range(1, 9))
        scene = office.Scene()
        office.lighting(scene, dict(lights=lights))
        entities = tomllib.loads("\n".join(scene.rows))["entities"]
        self.assertCountEqual([e["name"] for e in entities if "light" in e],
                              ["Strong"] + [f"Lamp{i}" for i in range(1, 8)])

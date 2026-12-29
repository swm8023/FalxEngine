"""Generated mesh definitions and ECS source format contracts, without external source art."""
import json
from pathlib import Path
import struct
import tempfile
import tomllib
import unittest

from ecs_scene import CUBE, DEFAULT_MATERIAL, SceneMeshes, encode, office_scene
from ue_import_office import uid


class SceneMeshesTest(unittest.TestCase):
    def setUp(self):
        work = Path(__file__).resolve().parents[2] / "build/verification/mesh-source-v2/ecs-scene"
        work.mkdir(parents=True, exist_ok=True)
        scratch = tempfile.TemporaryDirectory(dir=work)
        self.addCleanup(scratch.cleanup)
        self.project = Path(scratch.name)
        (self.project / "assets").mkdir()

    def model(self, parts, settings="", materials=None):
        path = self.project / "assets/model.glb"
        doc = dict(accessors=[dict(min=[-1, -2, 0], max=[1, 2, 3])], materials=materials or [],
                   meshes=[dict(name="Desk_ top", primitives=[dict(p, attributes=dict(POSITION=0)) for p in parts])])
        data = json.dumps(doc).encode()
        data += b" " * (-len(data) % 4)
        path.write_bytes(struct.pack("<4sIII4s", b"glTF", 2, 20 + len(data), len(data), b"JSON") + data)
        meta = f'uid = "{uid("file")}"\nkind = "model"\n[model]\nscale = 2.0\n{settings}'
        path.with_suffix(".glb.meta").write_text(meta, encoding="utf8")

    def test_shared_slots_and_effective_defaults_follow_glb_metadata(self):
        settings = f'''
active_variant = 1
material_overrides = {{ "slot:plate" = "{uid("plate")}", "desk_top:2" = "{uid("rim")}" }}
sub_assets = [
    {{kind="Mesh", source_index=0, uid="{uid("mesh")}"}},
    {{kind="Material", source_index=0, uid="{uid("original")}"}},
    {{kind="Material", source_index=1, uid="{uid("variant")}", extracted_to="{uid("extracted")}"}},
]
'''
        variant = dict(material=0, extensions=dict(KHR_materials_variants=dict(
            mappings=[dict(material=1, variants=[1])])))
        self.model([variant, dict(material=1), dict(material=1, extras=dict(falx_slot=42)), variant],
                   settings, [{}, dict(extras=dict(falx_slot="plate"))])
        renderer = dict(mesh=uid("mesh"), draw_materials=[uid("paint"), None, uid("rim"), uid("paint")])
        scene = tomllib.loads(office_scene(self.project, uid("scene"), "Test", [
            dict(id=1, name="Desk", mesh_renderer=renderer)]))
        self.assertEqual(scene["version"], 2)
        actual = scene["entities"][0]["components"]["falx.mesh_renderer"]
        self.assertEqual(actual, dict(version=1, mesh=uid("mesh"), material_overrides=[
            dict(slot=uid("original"), material=uid("paint")), dict(slot="42", material=uid("rim"))]))
        model = tomllib.loads((self.project / f'assets/meshes/{uid("mesh")}.mesh.toml').read_text("utf8"))
        self.assertEqual(model["levels"], [dict(geometry=uid("mesh"), ranges=[uid("original"), "plate", "42", uid("original")])])
        self.assertEqual([s["default_material"] for s in model["slots"]], [uid("extracted"), uid("plate"), uid("rim")])
        self.assertEqual(model["aabb_min"], [-2., -4., 0.])
        self.assertEqual(model["aabb_max"], [2., 4., 6.])

    def test_anonymous_ranges_keep_distinct_overrides_and_avoid_explicit_ids(self):
        key = f'range/{uid("file")}/0'
        named = dict(extras=dict(falx_slot=key))
        self.model([{}, named, named])
        models = SceneMeshes(self.project)
        renderer = models.renderer(uid("file"), [DEFAULT_MATERIAL, uid("glass"), uid("glass")])
        self.assertEqual([item["slot"] for item in renderer["material_overrides"]], [key + "/1", key])
        with self.assertRaisesRegex(ValueError, "conflicting instance"):
            models.renderer(uid("file"), [None, uid("glass"), uid("steel")])
        with self.assertRaises(ValueError):
            models.renderer(uid("file"), [None])

    def test_reject_old_scene_and_renderer_fields_preserve_ui(self):
        doc = dict(format="falx.ecs", kind="ui", version=1, entities=[])
        self.assertEqual(tomllib.loads(encode(doc)), doc)
        doc["kind"] = "scene"
        with self.assertRaisesRegex(ValueError, "v2 scene"):
            encode(doc)
        doc["version"] = 2
        for key in ("materials", "lod_meshes"):
            doc["entities"] = [dict(id=1, components={"falx.mesh_renderer": {key: []}})]
            with self.assertRaisesRegex(ValueError, "material_overrides"):
                encode(doc)
        for field in ({"mesh": uid("file")}, {"materials": []}):
            level = dict(threshold=50.0, **field)
            doc["entities"] = [dict(id=1, components={"falx.lod": dict(levels=[level])})]
            with self.assertRaisesRegex(ValueError, "thresholds only"):
                encode(doc)

    def test_reject_embedded_attachments_before_writing_generated_files(self):
        for key, value in (("lightmap", dict(scale=1.)), ("reflection_plane", [0., 1., 0., 0.])):
            with self.subTest(key=key):
                renderer = dict(mesh=CUBE, draw_materials=[None], **{key: value})
                with self.assertRaisesRegex(ValueError, "Entity 17.*" + key):
                    office_scene(self.project, uid("scene"), "Test", [
                        dict(id=17, name="Desk", mesh_renderer=renderer)])
                self.assertFalse((self.project / "assets/meshes").exists())

    def test_generate_twice_with_sibling_attachments_and_radian_pose(self):
        chart = dict(texture=uid("gi"), uv_transform=[.5, .25, .125, 0.], scale=3.125, dual_state=False)
        plane = [0., 1., 0., -.375]
        objects = [dict(id=17, name="Desk", position=[2., 3., 4.], rotation=[.4, -.8, .9],
                        mesh_renderer=dict(mesh=CUBE, draw_materials=[uid("paint")]),
                        lightmap=chart, planar_reflection=dict(plane=plane))]
        first = office_scene(self.project, uid("scene"), "Test", objects)
        definition = self.project / f"assets/meshes/{CUBE}.mesh.toml"
        initial = definition.read_bytes(), definition.stat().st_mtime_ns
        self.assertEqual(office_scene(self.project, uid("scene"), "Test", objects), first)
        self.assertEqual((definition.read_bytes(), definition.stat().st_mtime_ns), initial)
        doc = tomllib.loads(first)
        self.assertEqual((doc["uid"], doc["next_id"]), (uid("scene"), 18))
        row, = doc["entities"]
        self.assertEqual(row["id"], 17)
        components = row["components"]
        self.assertEqual(components["falx.transform"], dict(version=1, translation=[2., 3., 4.],
                                                            rotation=[.4, -.8, .9], scale=[1.] * 3))
        self.assertEqual(components["falx.mesh_renderer"], dict(
            version=1, mesh=CUBE, material_overrides=[dict(slot="main", material=uid("paint"))]))
        self.assertEqual(components["falx.lightmap"], dict(version=1, **chart))
        self.assertEqual(components["falx.planar_reflection"], dict(version=1, plane=plane))


if __name__ == "__main__":
    unittest.main()

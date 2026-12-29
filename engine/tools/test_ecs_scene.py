"""Generated mesh definitions and ECS source format contracts, without external source art."""
import json
from pathlib import Path
import struct
import tempfile
import tomllib
import unittest

from ecs_scene import DEFAULT_MATERIAL, SceneMeshes, encode, office_scene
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

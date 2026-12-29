"""Fast host-side tests. Run with python -B engine/tools/after_rain/alley_test.py."""
import hashlib
from io import BytesIO
import json
from pathlib import Path
import sys
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch
from zipfile import ZipFile

import numpy as np

import alley_check
from alley_materials import intermediate
import assemble
import common_bake
import source_cache
from alley_ground import LEVEL, puddle_mesh
from common import WORK, cache_output, cache_valid, meta, uid, write
from lightmap import IDENTITY
from ue_office_mesh import write_mesh


class AlleyBuild(unittest.TestCase):
    def setUp(self):
        WORK.mkdir(parents=True, exist_ok=True)
        tmp = tempfile.TemporaryDirectory(dir=WORK)
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.sources = self.root / "sources"
        self.enterContext(patch.multiple(source_cache, SOURCES=self.sources, STAGING=self.root / "staging"))
        assets = self.root / "assets"
        self.textures = assets / "textures/alley"
        self.materials = assets / "materials/alley"
        state = patch.multiple(alley_check, WORK=self.root, PROJECT=self.root,
                               ASSETS=assets, MODELS=assets / "models/alley",
                               TEXTURES=self.textures, MATERIALS=self.materials)
        state.start()
        self.addCleanup(state.stop)

    def texture(self, stem, key=None):
        path = self.textures / f"{stem}.png"
        write(path, b"example")
        return meta(path, key or "texture/" + stem, "texture", color_space="linear")

    def test_retire_only_owned_files_and_keep_indirect_references(self):
        self.texture("stale")
        active = self.texture("active")
        custom = self.texture("custom", "hand_authored")
        old = uid("material/old")
        write(self.materials / "old.material.toml",
              f'uid = "{old}"\n[textures]\nbase_color_map = "{active}"\n')
        write(alley_check.ASSETS / "other.scene.toml", f'material_overrides = [{{slot = "main", material = "{old}"}}]\n')
        generated, used = alley_check.generated_assets(), set()
        alley_check.retain_other_references(used, generated)
        self.assertEqual(used, {old, active})
        alley_check.retire_unused([p for key, files in generated.items() if key not in used for p in files])
        self.assertEqual(set(alley_check.generated_assets()), used)
        self.assertIn(custom, alley_check.catalog())
        self.assertEqual(len(list((self.root / "previous").rglob("stale.png*"))), 2)

    def test_model_uid_can_match_geometry_and_order_comes_from_ranges(self):
        source = alley_check.MODELS / "alley.glb"
        write(source, b"source")
        asset = meta(source, "mesh/alley", "model", scale=1.)
        definition = alley_check.ASSETS / f"meshes/{asset}.mesh.toml"
        write(definition, f'uid = "{asset}"\nslots = [{{id="a"}}, {{id="b"}}]\n'
                          f'levels = [{{geometry="{asset}", ranges=["b","a","b"]}}]\n')
        self.assertIn(asset, alley_check.catalog())
        renderer = dict(mesh=asset, material_overrides=[dict(slot="a", material="A"), dict(slot="b", material="B")])
        self.assertEqual(alley_check.draw_materials(renderer), ["B", "A", "B"])
        renderer["material_overrides"].pop()
        with self.assertRaisesRegex(ValueError, "slot assignments"):
            alley_check.draw_materials(renderer)
        generated, used = alley_check.generated_assets(), set()
        alley_check.retain_other_references(used, generated)
        self.assertFalse(used)
        self.assertIn(definition, generated[asset])

    def test_stable_metadata_and_duplicate_detection(self):
        self.texture("scan")
        file = self.textures / "scan.png.meta"
        initial = file.read_bytes(), file.stat().st_mtime_ns
        self.texture("scan")
        self.assertEqual(initial, (file.read_bytes(), file.stat().st_mtime_ns))
        self.texture("clone", "texture/scan")
        with self.assertRaisesRegex(ValueError, "Duplicate asset UID"):
            alley_check.catalog()

    def test_offline_and_explicit_blender_path_reach_shop_builder(self):
        export = self.root / "export.json"
        write(export, json.dumps({"meshes": [], "materials": {}, "shop": True}))
        binary = "工具 目录/blender.exe"
        args = ["assemble.py", "--offline", "--blender", binary]
        with (patch.object(sys, "argv", args),
              patch.multiple(assemble, EXPORT=export, MATERIAL_IDS=self.root / "materials.json", WORK=self.root),
              patch.object(assemble, "environment", return_value="sky"),
              patch.object(assemble, "source") as source,
              patch.object(assemble, "prepare_lighting", return_value=("scene-key", None)),
              patch.object(assemble, "convert_materials", return_value={}),
              patch.object(assemble, "invalidate_maps"),
              patch.object(assemble, "build_scene"),
              patch.object(assemble, "check"),
              patch("subprocess.run") as run):
            assemble.main()
        source.assert_called_once_with(True)
        shop, blender = run.call_args_list
        self.assertEqual(shop.args[0][-1], "--offline")
        self.assertEqual(shop.kwargs["env"]["BLENDER"], str(Path(binary).resolve()))
        self.assertEqual(blender.args[0][0], str(Path(binary).resolve()))
        self.assertIn("--disable-autoexec", blender.args[0])
        self.assertEqual(shop.kwargs["cwd"], self.root)
        self.assertEqual(blender.kwargs["cwd"], self.root)

    def test_bake_wrappers_share_device_and_republish_after_lightmaps(self):
        export = self.root / "export.json"
        write(export, json.dumps({"meshes": [], "shop": True}))
        args = ["assemble.py", "--scene-only", "--bake-probes", "--bake-lightmaps",
                "--blender", "blender-path", "--device", "OPTIX", "--threads", "3"]
        for single in (False, True):
            calls = []
            argv = args + (["--single-state"] if single else [])

            def probes(**kwargs):
                calls.append("probes")
                self.assertEqual(kwargs, dict(blender="blender-path", device="OPTIX",
                                              threads=3, quality="final", single_state=single))

            def pages(command, **kwargs):
                calls.append("lightmaps")
                self.assertEqual(command[:2], [sys.executable, "-B"])
                self.assertEqual(Path(command[2]).name, "lightmap.py")
                self.assertEqual(command[3:], ["--blender", "blender-path", "--device", "OPTIX",
                                               "--threads", "3"] + ([] if single else ["--dual-state"]))
                self.assertTrue(kwargs["check"])

            with (patch.object(sys, "argv", argv),
                  patch.multiple(assemble, EXPORT=export, MATERIAL_IDS=export, WORK=self.root),
                  patch.object(assemble, "environment", return_value="sky"),
                  patch.object(assemble, "prepare_lighting", return_value=("scene-key", single)),
                  patch.object(assemble, "exported_inputs", return_value="scene-key"),
                  patch.object(assemble, "probe_mode", return_value=not single),
                  patch.object(assemble, "invalidate_maps") as retire,
                  patch.object(assemble, "build_scene", side_effect=lambda *args: calls.append("publish")),
                  patch.object(assemble, "check"),
                  patch("irradiance.bake", side_effect=probes),
                  patch("subprocess.run", side_effect=pages)):
                assemble.main()
            self.assertEqual(calls, ["publish", "probes", "publish", "lightmaps", "publish"])
            self.assertEqual([c.kwargs["dual_state"] for c in retire.call_args_list],
                             [single, not single, not single])

    def test_lighting_digest_distinguishes_occluders_from_dynamic_props(self):
        work, models = self.root / "alley", self.root / "models"
        lamp = dict(name="shop_task", light=dict(intensity=8., range=4., color=[1., .5, .2]),
                    position=[1., 2., 3.], rotation=[0., .4, .2])
        facade = dict(name="wall", dynamic=None, materials=["brick"])
        moving = dict(name="bike", dynamic={"position": [1., 0., 0.]}, materials=["chrome"])
        image = work / "textures/brick.png"
        street = self.root / "street.hdr"
        write(street, b"sky")
        write(image, b"red wall")
        write(models / "wall.glb", b"wall")
        write(work / "lights.json", json.dumps(dict(mixed_lights=["shop_task"], exclude=["bike", "head"])))
        data = dict(meshes=[facade, moving], lights=[lamp, dict(name="head")], camera={},
                    materials=dict(brick=dict(images=dict(color=str(image)))))

        def key():
            write(work / "export.json", json.dumps(data))
            return common_bake.fingerprint(work=work, models=models, street=street)

        first = key()
        with patch.object(common_bake, "_digest", side_effect=AssertionError("cache miss")):
            data["camera"]["eye"] = [3., 1., 2.]
            moving["dynamic"]["position"][0] += .9
            data["lights"][1]["power"] = 42.
            self.assertEqual(first, key())
        for vector in (lamp["position"], lamp["rotation"], lamp["light"]["color"]):
            original = vector[0]
            vector[0] += .1
            self.assertNotEqual(first, key())
            vector[0] = original
        self.assertEqual(first, key())
        write(models / "wall.glb", b"adjacent occluder")
        self.assertNotEqual(first, key())
        write(models / "wall.glb", b"wall")
        self.assertEqual(first, key())
        write(image, b"white wall")
        self.assertNotEqual(first, key())
        write(image, b"red wall")
        write(street, b"dusk")
        self.assertNotEqual(first, key())

    def test_probe_certificate_tracks_source_and_payload(self):
        probe = self.root / "street.hdr.irradiance.bin"
        write(probe, b"lit")
        self.assertFalse(common_bake.probe_current(probe, "A"))
        common_bake.stamp_probe(probe, "A", dict(quality="preview", single_state=True))
        self.assertTrue(common_bake.probe_current(probe, "A"))
        self.assertFalse(common_bake.probe_current(probe, "B"))
        write(probe, b"truncated")
        self.assertFalse(common_bake.probe_current(probe, "A"))

    def test_preserve_submicron_bevel_jitter_but_not_actual_motion(self):
        path, draft = self.root / "source.glb", self.root / "candidate.glb"
        p = np.array([[0., 0., 0.], [1., 0., 0.], [.4, 1., 0.]])
        normal = np.tile([0., 0., 1.], (3, 1))
        uv = p[:, :2].copy()
        faces = np.array([[0, 1, 2]])
        data = [(p, normal, uv, faces, uv)]
        assemble.write_mesh(path, data)
        for x, expected in ((.4000004, True), (.40003, False)):
            p[2, 0] = x
            assemble.write_mesh(draft, data)
            self.assertNotEqual(path.read_bytes(), draft.read_bytes())
            self.assertEqual(alley_check.unchanged_mesh(path, draft.read_bytes(), 1), expected)

    def test_zip_rejects_traversal_and_absolute_paths(self):
        archive = self.sources / "alley/hidden_alley.zip"
        archive.parent.mkdir(parents=True)
        for filename in ("textures/../escape.jpg", "../escape.blend", "C:/escape.png", "/escape.exr"):
            with self.subTest(filename=filename):
                with ZipFile(archive, "w") as handle:
                    handle.writestr(filename, b"x")
                digest = hashlib.sha256(archive.read_bytes()).hexdigest()
                with patch.multiple(assemble, WORK=self.root, ARCHIVE_SHA256=digest):
                    with self.assertRaisesRegex(ValueError, "Unsafe asset path"):
                        assemble.source(offline=True)

    def test_sources_only_imports_the_verified_archive_without_building(self):
        archive = self.root / "hidden_alley.zip"
        cached = self.sources / "alley/hidden_alley.zip"
        archive.write_bytes(b"fixture, not a ZIP")
        digest = hashlib.sha256(archive.read_bytes()).hexdigest()
        args = ["assemble.py", "--offline", "--sources-only"]
        with (patch.object(sys, "argv", args), patch.multiple(assemble, WORK=self.root, ARCHIVE_SHA256=digest),
              patch.object(assemble, "environment", side_effect=AssertionError("Scene write")),
              patch.object(assemble, "urlopen", side_effect=AssertionError("Network")),
              patch("subprocess.run", side_effect=AssertionError("Blender")),
              patch("shop_assets.fetch_all") as shop):
            assemble.main()
            shop.assert_called_once_with(offline=True)
            self.assertEqual(cached.read_bytes(), archive.read_bytes())
            cached.write_bytes(b"broken")
            with self.assertRaisesRegex(ValueError, "SHA-256 mismatch"):
                assemble.main()
            self.assertEqual(cached.read_bytes(), b"broken")
            self.assertEqual(archive.read_bytes(), b"fixture, not a ZIP")
            cached.unlink()
            assemble.main()
            archive.unlink()
            stamp = cached.stat().st_mtime_ns
            assemble.main()
            self.assertEqual(cached.stat().st_mtime_ns, stamp)
            cached.unlink()
            with self.assertRaisesRegex(FileNotFoundError, "Offline input missing"):
                assemble.main()

    def test_archive_publishes_only_a_verified_complete_transfer(self):
        data = b"some bytes"
        digest = hashlib.sha256(data).hexdigest()
        first, second = BytesIO(data[:4]), BytesIO(data[4:])
        first.status, second.status = 200, 206
        second.headers = {"Content-Range": "bytes 4-9/10"}
        with (patch.multiple(assemble, WORK=self.root, ARCHIVE_SHA256=digest),
              patch.object(assemble, "urlopen", side_effect=[first, second]) as get):
            cached = assemble.source_archive(False)
            self.assertEqual(cached.read_bytes(), data)
            self.assertEqual(get.call_args.args[0].get_header("Range"), "bytes=4-")
            self.assertFalse(list(self.root.rglob("*.part")))

    def test_zip_repairs_same_size_damage_and_preserves_clean_files(self):
        archive = self.root / "hidden_alley.zip"
        blend = self.root / "ph_hidden_alley.blend"
        texture = self.root / "textures/s.png"
        with ZipFile(archive, "w") as handle:
            handle.writestr(blend.name, b"blend")
            handle.writestr("textures/s.png", b"correct")
        digest = hashlib.sha256(archive.read_bytes()).hexdigest()
        with patch.multiple(assemble, WORK=self.root, ARCHIVE_SHA256=digest, BLEND=blend):
            assemble.source(offline=True)
            stamp = blend.stat().st_mtime_ns
            texture.write_bytes(b"damaged")
            with patch("shutil.copyfileobj", side_effect=OSError("interrupted")):
                with self.assertRaisesRegex(OSError, "interrupted"):
                    assemble.source(offline=True)
            self.assertEqual(texture.read_bytes(), b"damaged")
            self.assertFalse(list(self.root.rglob("*.part")))
            assemble.source(offline=True)
            self.assertEqual(texture.read_bytes(), b"correct")
            self.assertEqual(blend.stat().st_mtime_ns, stamp)

    def test_intermediate_cache_detects_damage_and_interrupted_writes(self):
        pixels = np.arange(12, dtype=np.uint8).reshape(2, 2, 3)
        for name in ("normal.npy", "asphalt-v1.npz"):
            path = self.root / name
            with self.subTest(name=name):
                self.assertFalse(cache_valid(path))
                with cache_output(path) as output:
                    if name.endswith(".npy"):
                        np.save(output, pixels, allow_pickle=False)
                    else:
                        np.savez(output, NORMAL=pixels)
                self.assertTrue(cache_valid(path))
                with self.assertRaisesRegex(OSError, "interrupted"):
                    with cache_output(path) as output:
                        output.write(b"truncated")
                        raise OSError("interrupted")
                self.assertFalse(list(self.root.rglob("*.part")))
                if name.endswith(".npy"):
                    np.testing.assert_array_equal(intermediate(path), pixels)
                else:
                    with intermediate(path) as maps:
                        np.testing.assert_array_equal(maps["NORMAL"], pixels)
                data = bytearray(path.read_bytes())
                data[-1] ^= 1
                path.write_bytes(data)
                self.assertFalse(cache_valid(path))
                with self.assertRaisesRegex(ValueError, "without --reuse-export"):
                    intermediate(path)

    def test_require_baked_checks_every_active_receiver_and_state(self):
        pages = {"street": {"road"}, "workshop": {"wall"}, "yard": {"tree"}}
        dual = {"street", "workshop"}
        bindings = {name: dict(texture=uid("lightmap/" + page))
                    for page, names in pages.items() for name in names}
        alley_check.check_receivers(bindings, pages, set())
        for name in ("road", "wall"):
            # Simulate 0/2 and 1/2 dual pages even if the index and scene agree.
            with self.assertRaisesRegex(ValueError, "dual-state"):
                alley_check.check_receivers(bindings, pages, dual)
            bindings[name]["dual_state"] = True
        alley_check.check_receivers(bindings, pages, dual)
        with self.assertRaisesRegex(ValueError, "single-state"):
            alley_check.check_receivers(bindings, pages, set())
        bindings.pop("wall")
        with self.assertRaisesRegex(ValueError, "Missing or unexpected workshop receivers"):
            alley_check.check_receivers(bindings, pages, dual)

    def test_rebuild_scene_with_dual_chart_and_near_pool_only_reflection(self):
        scene = alley_check.ASSETS / "scenes/main.scene.toml"
        write(self.root / "project.toml", f'entry_scene = "{uid("main")}"\n')
        alley_check.MODELS.mkdir(parents=True)

        def model(name):
            path = alley_check.MODELS / (name + ".glb")
            uv = [[0., 0.], [0., 1.], [1., 0.]]
            write_mesh(path, [([[0., 0., 0.], [0., 0., 1.], [1., 0., 0.]], [[0., 1., 0.]] * 3,
                               uv, [[0, 1, 2]], uv)])
            return meta(path, "mesh/" + name, "model", scale=1.)

        street = model("street")
        pools = [("puddles", .2, model("puddles")), ("puddles_far_0", .3, model("puddles_far_0"))]
        materials = {k: uid("material/" + k) for k in ("road", "water")}
        for key, asset in materials.items():
            write(self.materials / f"{key}.material.toml", f'uid = "{asset}"\n')
        texture = self.texture("chart", "lightmap/street")
        maps = dict(street=dict(texture=texture, uv_transform=[.5, 1., .25, 0.], scale=3.1,
                                dual_state=True, baked_model=IDENTITY))
        data = dict(camera=dict(eye=[0., 1., 2.]), shop=False, lights=[],
                    meshes=[dict(mesh=street, name="street", dynamic=None, materials=["road"])])
        args = SimpleNamespace(ripples="still", alley_only=True)
        with (patch.multiple(assemble, WORK=self.root, PROJECT=self.root, SCENE=scene),
              patch.object(assemble, "water", return_value=pools),
              patch.object(assemble.wet, "generate", return_value=materials["water"]),
              patch.object(assemble, "load_lightmaps", return_value=maps)):
            assemble.build_scene(data, materials, None, args, "bake", True)
            first = scene.read_bytes()
            assemble.build_scene(data, materials, None, args, "bake", True)
            self.assertEqual(scene.read_bytes(), first)
        rows = {row["id"]: row["components"] for row in alley_check.load(scene)["entities"]}
        self.assertEqual(rows[5]["falx.lightmap"], dict(version=1, **maps["street"]))
        self.assertEqual(rows[5]["falx.mesh_renderer"], dict(version=1, mesh=street, cast_shadow=True,
                         receive_shadow=True, material_overrides=[dict(slot="main", material=materials["road"])]))
        self.assertEqual(rows[6]["falx.transform"]["translation"], [0., .2, 0.])
        self.assertEqual(rows[6]["falx.planar_reflection"], dict(version=1, plane=[0., 1., 0., 0.]))
        self.assertNotIn("falx.planar_reflection", rows[7])
        self.assertNotIn("falx.lightmap", rows[6])
        with (patch.object(alley_check, "SCENE", scene), patch.object(alley_check, "check_bakes") as bakes):
            alley_check.check(deep=False, require_baked=True)
            self.assertEqual(bakes.call_args.args[1], maps)

    def test_water_clip_matches_road_and_depth(self):
        p = np.array([[1., 0., LEVEL - .02], [2., 0., LEVEL + .02], [1., 1., LEVEL + .02]])
        pos, normal, uv, tri, depth = puddle_mesh(p, np.array([[0, 1, 2]]))
        self.assertEqual(tri.shape, (1, 3))
        np.testing.assert_array_equal(normal, np.tile([0., 1., 0.], (3, 1)))
        np.testing.assert_array_equal(uv, pos[:, [0, 2]])
        np.testing.assert_allclose(uv, [[1., 0.], [1.5, 0.], [1., -.5]])
        np.testing.assert_allclose(depth, [[1., .5], [0., 0.], [0., 0.]])


if __name__ == "__main__":
    unittest.main()

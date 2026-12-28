"""Run with python -B engine/tools/after_rain/lightmap_test.py [--cycles]."""
from contextlib import redirect_stderr
import io
import json
from pathlib import Path
import struct
import sys
import tempfile
import unittest
from unittest.mock import patch

import numpy as np
from PIL import Image

import lightmap as lm
import lightmap_atlas as atlas
from lightmap_cycles import switch_lights
from ue_office_mesh import write_mesh


class LightmapTests(unittest.TestCase):
    def setUp(self):
        lm.CACHE.mkdir(exist_ok=True, parents=True)
        scratch = tempfile.TemporaryDirectory(dir=lm.CACHE)
        self.addCleanup(scratch.cleanup)
        self.root = Path(scratch.name)
        self.models = self.root / "input/models"
        self.models.mkdir(parents=True)
        self.name = "floor_01_main_02"
        self.source = self.models / f"{self.name}.glb"
        self.records = [dict(name=self.name, triangles=1, dynamic=None)]
        self.uv1 = np.array([[.04, .23], [.32, .29], [.09, .94]], np.float32)
        self.vertices = np.array([[-1., 0., 2.], [2., 0., 2.], [-1., 0., -2.]], np.float32)
        self.normals = np.tile([0., 1., 0.], (3, 1))

    def mesh(self, uv):
        write_mesh(self.source, [(self.vertices, self.normals, self.uv1 * 5.,
                                  np.array([[0, 1, 2]]), uv)])

    def test_uv1_axes_and_moving_fallback(self):
        self.mesh(self.uv1)
        chart = atlas.prepare("street", 512, self.records, self.root)[self.name]
        u, v, x, y = chart["uv_transform"]
        with np.load(self.root / "receivers.npz") as data:
            np.testing.assert_allclose(data["positions"], [[-1., -2., 0.], [2., -2., 0.], [-1., 2., 0.]])
            np.testing.assert_allclose(data["normals"], np.tile([0., 0., 1.], (3, 1)))
            uv = data["uv"]
            uv[:, 1] = 1 - uv[:, 1]
            np.testing.assert_allclose(uv, self.uv1 * (u, v) + (x, y), atol=1e-6)
        self.records[0]["dynamic"] = dict(position=[1, 0, 0])
        self.assertFalse(atlas.prepare("street", 512, self.records, self.root))

    def test_no_uv0_fallback(self):
        for uv in (None, self.uv1 * 2):
            self.mesh(uv)
            with self.assertRaises(ValueError):
                atlas.prepare("street", 512, self.records, self.root)

    def test_gain_follows_single_and_dual_probes(self):
        volume = self.root / "street.hdr.irradiance.bin"
        with patch("irradiance.VOLUME", volume), patch("irradiance.DEFAULT_GAIN", 1.55):
            self.assertEqual(lm.probe_gain(), 1.55)
            for magic in (b"FLXIRR01", b"FLXIRR02"):
                volume.write_bytes(struct.pack("<8s4f", magic, -3., 0., 2., 1.625))
                self.assertEqual(lm.probe_gain(), 1.625)
            volume.write_bytes(struct.pack("<8s4f", b"FLXIRR02", -3., 0., 2., float("nan")))
            with self.assertRaises(ValueError):
                lm.probe_gain()

    def test_subpixel_island_preserves_seams(self):
        # A 0.2px strip split at a material seam still needs a sample
        # independent of the next wall, even between two texel centres.
        uv = np.array([[1.9, 1.], [2.1, 1.], [2.1, 8.], [1.9, 1.], [2.1, 8.],
                       [1.9, 8.], [4., 1.], [8., 1.], [4., 8.]], np.float32)
        faces = np.arange(9).reshape(3, 3)
        sample, support = atlas.bake_charts(uv, faces)
        np.testing.assert_array_equal(support, [[1, 0, 3, 9], [3, 0, 9, 9]])
        np.testing.assert_allclose(sample[:6, 0] - uv[:6, 0], .5, atol=1e-6)
        np.testing.assert_array_equal(sample[:6, 1], uv[:6, 1])
        np.testing.assert_array_equal(sample[6:], uv[6:])

    def test_linear_rgb_and_independent_visibility(self):
        valid = np.ones((10, 22), bool)
        valid[:, 10:12] = False
        sky = np.zeros((*valid.shape, 3))
        sky[:, :10] = [1., .25, .0625]
        bounce = sky * .3
        ao = np.full(valid.shape, .27)
        encoded, scale = atlas.encode(bounce, sky, ao, valid)
        decoded = (encoded[:, :, :3] / 255.) ** 2 * scale
        np.testing.assert_allclose(decoded[valid], (sky + bounce)[valid], atol=.003)
        self.assertTrue(np.all(encoded[valid, 3] == round(.27 * 255)))
        self.assertTrue(np.array_equal(encoded[:, 10], encoded[:, 9]))
        self.assertTrue(np.array_equal(encoded[:, 11], encoded[:, 12]))
        self.assertFalse(encoded[:, 11:, :3].any())

    def test_thin_gutter_uses_uv1_owner(self):
        # Column 4 has valid neighbours on both sides. Its bilinear weight
        # belongs to the left island even if the right neighbour is first.
        valid = np.ones((8, 8), bool)
        valid[:, 4] = False
        sky = np.zeros((8, 8, 3), np.float32)
        sky[:, :4, 0] = 1.
        sky[:, 5:, 2] = 1.
        support = [[0, 0, 5, 8], [5, 0, 8, 8]]
        encoded, _ = atlas.encode(sky, sky, np.ones_like(valid), valid, support=support)
        self.assertTrue((encoded[:, 4] == [255, 0, 0, 255]).all())
        self.assertTrue((encoded[:, 5] == [0, 0, 255, 255]).all())

    def test_cli_follows_certified_probes(self):
        from common_bake import probe_mode
        key = "a" * 64
        street = self.root / "street.hdr"
        rig = self.root / "lights.json"
        shop = ["shop_pendant", "shop_fill", "shop_task", "shop_spill", "shop_sill", "shop_sill_fill"]
        lm.save(rig, dict(mixed_lights=["Dusk", *shop]))

        def install(dual):
            for kind, magic in (("irradiance", b"FLXIRR0"), ("reflections", b"FLXRCP0")):
                file = self.root / f"street.hdr.{kind}.bin"
                file.write_bytes(magic + (b"2" if dual else b"1"))
                settings = dict(single_state=not dual, switch_lights=shop if dual else [])
                lm.save(file.with_suffix(".bin.json"), dict(fingerprint=key, sha256=lm.digest(file), settings=settings))

        def run(*flags):
            with patch.object(sys, "argv", ["lightmap.py", "--page", "street", *flags]):
                lm.main()
            return json.loads((self.root / "job.json").read_text(encoding="utf8"))["dual_state"]

        def reject(*flags):
            with redirect_stderr(io.StringIO()) as error, self.assertRaises(SystemExit) as caught:
                run(*flags)
            self.assertEqual(caught.exception.code, 2)
            return error.getvalue()

        with (patch.multiple(lm, CACHE=self.root, WORK=self.root),
              patch.object(lm, "snapshot", return_value=dict(meshes=[])),
              patch("common_bake.fingerprint", return_value=key),
              patch("common_bake.probe_mode", side_effect=lambda k: probe_mode(k, street=street, work=self.root)),
              patch.object(atlas, "prepare", return_value={}), patch.object(lm, "blender") as blender):
            self.assertIs(run(), False)
            self.assertIs(run("--dual-state"), True)
            reject("--dual-state", "--single-state")
            install(False)
            self.assertIs(run(), False)
            self.assertIs(run("--single-state"), False)
            self.assertIn("require --single-state", reject("--dual-state"))
            install(True)
            self.assertIs(run(), True)
            self.assertIs(run("--dual-state"), True)
            self.assertIn("require --dual-state", reject("--single-state"))
            self.assertIs(run("--preview", "--single-state"), False)
            with self.assertRaisesRegex(ValueError, "require --dual-state"):
                lm.ensure_current(dict(fingerprint=key, dual_state=False))
            lm.save(rig, dict(mixed_lights=["Dusk"]))
            self.assertIn("switches", reject())
            self.assertIn("switchable shop light", reject("--preview", "--dual-state"))
            blender.assert_not_called()

    def test_switch_and_shared_exposure(self):
        rig = dict(mixed_lights=["yard_threshold", "shop_task", "Dusk", "shop_sill_fill"],
                   exclude=["shop_task_glow", "shop_door", "bike_stop"])
        self.assertEqual(switch_lights(rig), ["shop_task", "shop_sill_fill"])
        valid = np.ones((12, 12), bool)
        valid[:, :2] = False
        # The tiny blue inversion simulates independent sampling noise.
        sky = np.broadcast_to([.1, .2, .3], (*valid.shape, 3))
        on = np.broadcast_to([.9, .35, .0], sky.shape)
        off = np.broadcast_to([.15, .05, .02], sky.shape)
        path = self.root / "dual.png"
        passes = self.root / "passes.npz"
        np.savez(passes, sky=sky, bounce=on, bounce_off=off,
                 contact=np.full(valid.shape, .73), valid=valid)
        chart = dict(rect=[0, 0, 12, 12], uv_transform=[1., 1., 0., 0.])
        entries = atlas.pack(path, passes, {self.name: chart})
        image = np.asarray(Image.open(path))
        self.assertEqual(image.shape, (12, 24, 4))
        left, right = np.split(image, 2, axis=1)
        np.testing.assert_array_equal(left[:, :, 3], right[:, :, 3])
        self.assertTrue((left >= right).all())
        scale = entries[self.name]["scale"]
        np.testing.assert_allclose((left[0, 0, :3] / 255.) ** 2 * scale, [1., .55, .31], atol=.004)
        np.testing.assert_allclose((right[0, 0, :3] / 255.) ** 2 * scale, [.25, .25, .31], atol=.004)

    def test_publish_load_and_invalidations(self):
        self.mesh(self.uv1)
        folder = self.root / "published"
        texture = self.root / "street.png"
        Image.new("RGBA", (64, 64), (32, 63, 252, 17)).save(texture)
        entry = dict(uv_transform=[1., 1., 0., 0.], scale=2.)
        current = "a" * 64
        stale = "b" * 64
        with (patch.object(lm, "INPUT", self.root / "input"), patch.object(lm, "CACHE", self.root),
              patch.object(lm, "OUTPUT", folder), patch.object(lm, "probe_gain", return_value=1.55),
              patch("common_bake.probe_mode", return_value=None),
              patch("common_bake.fingerprint", return_value=current)):
            def load(key=current):
                return lm.load_lightmaps(self.records, folder=folder, models=self.models, fingerprint=key)

            self.assertEqual(load(), {})
            with self.assertRaises(RuntimeError):
                lm.publish("street", texture, {self.name: entry}, dict(size=64, fingerprint=stale))
            self.assertFalse((folder / lm.INDEX).exists())
            lm.publish("street", texture, {self.name: entry}, dict(size=64, fingerprint=current))
            self.assertEqual(load(stale), {})
            self.assertEqual(load()[self.name], dict(texture=lm.uid("lightmap/street"),
                             uv_transform=[1., 1., 0., 0.], scale=3.1, baked_model=lm.IDENTITY))
            Image.new("RGBA", (128, 64), (32, 63, 252, 17)).save(texture)
            lm.publish("street", texture, {self.name: entry}, dict(size=64, dual_state=True, fingerprint=current))
            self.assertTrue(load()[self.name]["dual_state"])
            self.assertEqual(lm.load_lightmaps(self.records, folder=folder, models=self.models,
                                               fingerprint=current, dual_state=False), {})
            self.assertIn("max_size = 128", (folder / "street.png.meta").read_text())
            self.records[0]["dynamic"] = {"scale": [1., 1., 1.]}
            self.assertEqual(load(), {})
            self.records[0]["dynamic"] = None
            self.mesh(self.uv1 * .96)
            self.assertEqual(load(), {})
            self.mesh(self.uv1)
            lm.invalidate(current)
            self.assertTrue(load())
            Image.new("RGBA", (128, 64), (48, 72, 128, 255)).save(self.root / "west.png")
            lm.publish("west", self.root / "west.png", {}, dict(size=64, dual_state=True, fingerprint=current))
            (folder / "street.png").write_bytes(b"truncated")
            self.assertEqual(load(), {})
            lm.invalidate(current, dual_state=False)
            self.assertFalse((folder / "west.png").exists())
            self.assertEqual(len(list((self.root / "previous").rglob("west.png.meta"))), 1)
            self.assertEqual((folder / "street.png").read_bytes(), b"truncated")
            self.assertEqual(lm.read_index(folder / lm.INDEX)["pages"], {})

    def test_light_change_during_publication(self):
        self.mesh(self.uv1)
        folder = self.root / "published"
        texture = self.root / "street.png"
        Image.new("RGBA", (64, 64)).save(texture)
        old, new = "a" * 64, "b" * 64
        job = dict(size=64, fingerprint=old)
        entry = dict(uv_transform=[1., 1., 0., 0.], scale=2.)

        def current():
            # A light moves after the last preflight. The receiver GLB and
            # texture are still byte-identical to the ones just published.
            return new if (folder / lm.INDEX).exists() else old

        with (patch.multiple(lm, INPUT=self.root / "input", CACHE=self.root, OUTPUT=folder),
              patch.object(lm, "probe_gain", return_value=1.55),
              patch("common_bake.probe_mode", return_value=None),
              patch("common_bake.fingerprint", side_effect=current)):
            with self.assertRaisesRegex(RuntimeError, "inputs changed"):
                lm.publish("street", texture, {self.name: entry}, job)
            self.assertEqual(lm.read_index(folder / lm.INDEX)["pages"]["street"]["fingerprint"], old)
            self.assertEqual(lm.load_lightmaps(self.records, folder=folder, models=self.models), {})
            with patch("common_bake.fingerprint", return_value=old):
                self.assertIn(self.name, lm.load_lightmaps(self.records, folder=folder, models=self.models))
            with patch("common_bake.fingerprint", side_effect=FileNotFoundError):
                self.assertEqual(lm.load_lightmaps(self.records, folder=folder, models=self.models), {})

    def test_foreign_texture_is_never_replaced(self):
        folder = self.root / "published"
        folder.mkdir()
        image = self.root / "street.png"
        Image.new("RGBA", (64, 64)).save(image)
        target = folder / image.name
        target.write_bytes(b"hand-authored")
        meta = folder / "street.png.meta"
        meta.write_text('uid = "external"\nkind = "texture"\n[texture]\ntexture_type = "lightmap"\n')
        with patch.object(lm, "OUTPUT", folder), self.assertRaisesRegex(ValueError, "unrelated asset"):
            lm.publish("street", image, {}, dict(size=64, fingerprint="a" * 64))
        self.assertEqual(target.read_bytes(), b"hand-authored")


if __name__ == "__main__":
    if "--cycles" in sys.argv:
        sys.argv.remove("--cycles")
        lm.blender("blender", 2, test=True)
    unittest.main()

"""Run with python -B engine/tools/after_rain/shop_assets_test.py. No network or Blender."""
import hashlib
from io import BytesIO
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import numpy as np
import requests

import shop_assets as shop
from shop_finishes import burnish, road_rubber, weather_door


def response(data, status=200):
    result = requests.Response()
    result.status_code = status
    result.url = "https://example.invalid/asset"
    result.raw = BytesIO(data)
    return result


class SourceFiles(unittest.TestCase):
    def setUp(self):
        shop.CACHE.mkdir(parents=True, exist_ok=True)
        cache = tempfile.TemporaryDirectory(prefix="修理铺 测试 ", dir=shop.CACHE)
        self.addCleanup(cache.cleanup)
        self.enterContext(patch.object(shop, "CACHE", Path(cache.name)))
        self.get = self.enterContext(patch("requests.get", side_effect=AssertionError("Unexpected download")))
        self.wait = self.enterContext(patch("shop_assets.time.sleep"))
        self.name = "pliers"
        self.folder = shop.CACHE / "cc0" / self.name
        self.files = {key: remote.encode() for key, remote in shop.urls(self.name)}
        pins = {key: hashlib.sha256(data).hexdigest() for key, data in self.files.items()}
        self.enterContext(patch.dict(shop.MODELS, {self.name: ("4k", pins)}))
        for key, data in self.files.items():
            path = self.folder / key
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(data)
        self.key = "textures/pliers_diff_1k.jpg"
        self.path = self.folder / self.key

    def test_offline_reports_exact_input_and_never_requests_it(self):
        shop.fetch(self.name, offline=True)
        self.path.write_bytes(b"damaged")
        with self.assertRaisesRegex(ValueError, "SHA-256 mismatch") as error:
            shop.fetch(self.name, offline=True)
        self.assertIn(str(self.path), str(error.exception))
        self.path.unlink()
        with self.assertRaisesRegex(FileNotFoundError, "Offline input missing") as error:
            shop.fetch(self.name, offline=True)
        self.assertIn(str(self.path), str(error.exception))
        self.get.assert_not_called()

    def test_interrupted_repair_retries_only_the_corrupt_input(self):
        good = self.files[self.key]
        damaged = bytes(len(good))
        self.path.write_bytes(damaged)

        def drop_connection(_):
            yield good[:10]
            self.assertEqual(self.path.read_bytes(), damaged)
            raise requests.exceptions.ConnectionError("Interrupted stream")

        broken = response(b"")
        broken.iter_content = drop_connection
        self.get.side_effect = [broken, response(b"", 503), response(good)]
        shop.fetch(self.name)
        self.assertEqual(self.path.read_bytes(), good)
        shop.fetch(self.name)
        self.assertEqual(self.get.call_count, 3)
        self.assertTrue(all(c.args[0].endswith(self.path.name) for c in self.get.call_args_list))
        self.assertEqual(self.wait.call_count, 2)
        self.assertFalse(list(self.folder.rglob("*.part")))

    def test_bad_response_leaves_old_file_and_allows_a_later_retry(self):
        self.path.write_bytes(b"old")
        self.get.side_effect = [response(b"wrong") for _ in range(3)] + [response(self.files[self.key])]
        with self.assertRaisesRegex(RuntimeError, "SHA-256 mismatch") as error:
            shop.fetch(self.name)
        self.assertIn(str(self.path), str(error.exception))
        self.assertEqual(self.path.read_bytes(), b"old")
        self.assertFalse(list(self.folder.rglob("*.part")))
        shop.fetch(self.name)
        self.assertEqual(self.path.read_bytes(), self.files[self.key])

    def test_missing_input_and_permanent_failure(self):
        self.path.unlink()
        self.get.side_effect = [response(b"", 404), response(self.files[self.key])]
        with self.assertRaisesRegex(RuntimeError, "404"):
            shop.fetch(self.name)
        self.assertFalse(self.path.exists())
        self.wait.assert_not_called()
        shop.fetch(self.name)
        self.assertEqual(self.path.read_bytes(), self.files[self.key])


class SurfaceFinishes(unittest.TestCase):
    def test_tyres_and_castings_keep_unit_normals_and_reproduce(self):
        def finish(tag):
            color = np.full((256, 256, 3), .1, np.float32)
            normal = np.zeros_like(color)
            normal[..., 2] = 1.
            if tag in ("tread", "rubber"):
                roughness = road_rubber(tag, color, normal)
            else:
                color, roughness, metal = burnish(tag, color, normal, .5, .7)
                self.assertTrue(np.all((0 <= metal) & (metal <= 1)))
            np.testing.assert_allclose(np.linalg.norm(normal, axis=2), 1., atol=1e-6)
            self.assertTrue(np.all((0 < roughness) & (roughness < 1)))
            if tag == "tread":
                # The wet contact band straddles the UV seam.
                self.assertLess(roughness[[0, -1]].mean(), roughness[50:64].mean())
            return color, normal, roughness

        for tag in ("tread", "rubber", "casting", "alloy"):
            with self.subTest(tag=tag):
                for a, b in zip(finish(tag), finish(tag)):
                    np.testing.assert_array_equal(a, b)

    def test_door_sill_exposes_more_wood_than_the_middle_of_the_staves(self):
        color = np.full((512, 512, 3), .1, np.float32)
        roughness = weather_door(color, np.full_like(color, .5))
        z = (1. - np.arange(512) / 512) * 1.53
        edge = abs(z - .016) < .01
        middle = abs(z - .5) < .1
        self.assertGreater(color[edge, :, 0].mean(), color[middle, :, 0].mean())
        self.assertGreater(roughness[edge].mean(), roughness[middle].mean())


class SourceManifest(unittest.TestCase):
    def test_all_declared_downloads_have_exactly_one_pin(self):
        for name, (_, pins) in (shop.MODELS | shop.TEXTURES).items():
            self.assertCountEqual(pins, [key for key, _ in shop.urls(name)])
            for digest in pins.values():
                self.assertRegex(digest, r"^[a-f0-9]{64}$")


if __name__ == "__main__":
    unittest.main()

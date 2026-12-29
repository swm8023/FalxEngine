"""Offline checks for the cinematic office. No UE export or GPU needed."""

import itertools
import json
import tempfile
import tomllib
import unittest
from pathlib import Path
from types import SimpleNamespace

import numpy as np
import ue_office_binding as binding
import ue_office_botany as botany
import ue_office_cinematic as scene
import ue_office_curves as curves
import ue_office_film as film
import ue_office_lamp as lamp
import ue_office_pantry as pantry
import ue_office_porcelain as china
from PIL import Image
from ue_office_atlas import atlas_layout, select_receivers
from ue_office_mesh import combine, glb, write_mesh
from ue_office_occlusion import geometry


class CinematicTests(unittest.TestCase):
    def test_assemble_preserves_baked_pose_and_local_polished_plane(self):
        work = scene.office.ROOT / "build/verification/ecs-cell-layout"
        work.mkdir(parents=True, exist_ok=True)
        with tempfile.TemporaryDirectory(dir=work) as temp:
            root = Path(temp)
            args = SimpleNamespace(output=root, scene_only=True, detail=None, heat=None, probe=None,
                                   bake=root, close_bake=[], camera="beauty")
            cameras = scene.cameras()
            lights = scene.office.Scene()
            scene.lighting(lights, cameras[args.camera], args.probe)
            items = tomllib.loads("\n".join(lights.rows))["entities"]
            idx = len(items) + 1
            positions = [[0., .375, 0.], [0., .375, 2.], [2., .375, 0.]]
            uv = [[0., 0.], [0., 1.], [1., 0.]]
            mesh = glb(root / "assets", "desk", positions, [[0., 1., 0.]] * 3, uv, [[0, 1, 2]], uv)
            paint = scene.office.uid("paint")
            desk = dict(id=idx, name="Desk", visible=True, file=root / "assets/models/desk.glb",
                        position=[2., 3., 4.], rotation=[0., .5, 0.], scale=[1., 2., 1.],
                        surfaces=[scene.FLOOR], mesh_renderer=dict(mesh=mesh, draw_materials=[paint]))
            items.append(desk)
            chart = [.25, .25, .125, .125]
            (root / "layout.json").write_text(json.dumps({idx: chart}), encoding="utf8")
            for layer in ("bounce", "skylight"):
                np.save(root / layer, np.ones((32, 32, 3), np.float16))

            def assemble():
                scene.assemble(args, dict(source="test"), {}, {}, items, cameras)
                return (root / "assets/scenes/main.scene.toml").read_bytes()

            first = assemble()
            self.assertEqual(assemble(), first)
            doc = tomllib.loads(first.decode())
            self.assertEqual(doc["uid"], scene.office.uid("test"))
            c = next(row["components"] for row in doc["entities"] if row["id"] == idx)
            self.assertEqual(c["falx.mesh_renderer"], dict(version=1, mesh=mesh,
                             material_overrides=[dict(slot="main", material=paint)]))
            self.assertEqual(c["falx.transform"]["rotation"], [0., .5, 0.])
            self.assertEqual(c["falx.planar_reflection"], dict(version=1, plane=[0., 1., 0., -.375]))
            lightmap = c["falx.lightmap"]
            self.assertEqual(lightmap["version"], 1)
            self.assertEqual(lightmap["texture"], scene.BAKELIGHT)
            self.assertEqual(lightmap["uv_transform"], chart)
            self.assertAlmostEqual(lightmap["scale"], 2., places=3)
            self.assertEqual(lightmap["baked_model"], scene.baked_matrix(desk))
            self.assertNotIn("dual_state", lightmap)

    def test_foreground_volumes_have_unique_titles_and_cover_cells(self):
        selected = [binding.edition({"id": i}, binding.COVERS) for i in binding.DESK]
        self.assertEqual(len(selected), 18)
        for values in zip(*selected, strict=True):
            self.assertEqual(len(set(values)), len(selected))
        first = dict(binding.EDITIONS["bindings"])
        self.assertTrue(all(binding.edition({"id": i}, first)[0] in first for i in binding.DESK))

    def test_crown_glass_is_a_closed_symmetric_lens_with_consistent_normals(self):
        p, n, uv, f, lm = curves.crown_glass()
        self.assertIsNone(lm)
        self.assertTrue(np.isfinite(p).all() and (uv >= 0.0).all() and (uv <= 1.0).all())
        np.testing.assert_allclose(np.linalg.norm(n, axis=1), 1, atol=1e-6)
        a, b, c = p[f].transpose(1, 0, 2)
        edges = np.concatenate([f[:, [0, 1]], f[:, [1, 2]], f[:, [2, 0]]])
        _, counts = np.unique(np.sort(edges, axis=1), axis=0, return_counts=True)
        self.assertTrue((counts == 2).all())
        self.assertTrue((np.sum(np.cross(b - a, c - a) * n[f].mean(1), axis=1) > 0).all())
        self.assertAlmostEqual(np.ptp(p[:, 2]), curves.LENS_DEPTH)
        local = p - curves.LENS_CENTER
        centers = local - curves.LENS_RADIUS * n
        np.testing.assert_allclose(centers[:, :2], 0.0, atol=1e-7)
        np.testing.assert_allclose(abs(centers[:, 2]), curves.LENS_RADIUS - curves.LENS_DEPTH / 2, atol=1e-7)

    def test_interactive_and_offline_moves_match(self):
        a, b = film.frames(), film.frames(48)
        self.assertEqual((len(a), len(b)), (456, 912))
        self.assertEqual(
            [x["shot"] for x in b if x["cut"]], ["porcelain", "bindings", "lamplight", "hearth", "room"]
        )
        self.assertTrue(all(x["near"] < x["focus"] < x["far"] for x in b))
        with tempfile.TemporaryDirectory() as temp:
            project = Path(temp)
            (project / "settings").mkdir()
            scene.write_views(project, "test", scene.cameras())
            manifest = json.loads((project / "settings/views.json").read_text(encoding="utf8"))
            self.assertEqual(manifest["scene"], "test")
            self.assertEqual(manifest["fps"], 48)
            self.assertEqual(manifest["frames"], b)
            keys = [mark["id"] for mark in manifest["bookmarks"]]
            self.assertEqual(len(keys), len(set(keys)))
            self.assertIn("tea", keys)
            for item in manifest["bookmarks"]:
                pose = item["pose"]
                self.assertGreater(np.linalg.norm(np.subtract(pose["eye"], pose["look_at"])), 0.01)
                self.assertTrue(0.0 < pose["fov_y"] < np.pi)

    def test_chimney_material_passes_light_and_keeps_uv_transform(self):
        info = {"name": "MI_Pirate_Schooi_PotionRoom_Kerosene"}
        cfg = scene.surface(info)["properties"]
        text = scene.materials._material("oil", info, {"base": "dirt"}, cfg)
        glass = tomllib.loads(text)
        self.assertNotIn("base_color_texture", glass)
        self.assertEqual(glass["uv_transform"], [1.0, 1.0, 0.0, 0.0])
        self.assertEqual(glass["alpha_mode"], "blend")
        self.assertAlmostEqual(glass["transmission"]["ior"], 1.52)
        self.assertGreater(glass["transmission"]["amount"], 0.9)

    def test_botanical_parts_have_consistent_normals_and_distinct_charts(self):
        class Sample:
            @staticmethod
            def uv(_slot, t, s):
                return ((s + 1.0) * 0.5, t)

        y = np.array([0.0, 1.0, 0.0])
        flower = (np.array([-0.12, 0.64, 0.06]), y, 0.143)
        frond = (np.array([0.05, 0.79, 0.02]), np.array([0.47, 1.68, -0.22]), 1.72)
        for parts in (botany.bouquet([flower], Sample()), botany.palm([frond], Sample())):
            spans = []
            for p, n, uv, f, light in parts:
                self.assertTrue(np.isfinite(p).all())
                np.testing.assert_allclose(np.linalg.norm(n, axis=1), 1.0, atol=1e-5)
                self.assertTrue(np.all((uv >= 0.0) & (uv <= 1.0)))
                self.assertTrue(np.all((light > 0.0) & (light < 1.0)))
                spans.append((light[:, 1].min(), light[:, 1].max()))
                a, b, c = p[f].transpose(1, 0, 2)
                self.assertTrue(np.all((np.cross(b - a, c - a) * n[f].sum(1)).sum(1) > 0.0))
            self.assertTrue(all(left[1] < right[0] for left, right in itertools.pairwise(spans)))

    def test_cup_handle_does_not_pierce_the_bowl(self):
        p, n, uv, faces, lm = china.handle((0, 0, 0), 0.0, (0.0, 0.0, 1.0, 1.0))
        profile = china.curve(china.CUP, 4)
        inside = profile[22 * 4 :][::-1]
        outside = profile[6 * 4 : 22 * 4]
        radius = np.linalg.norm(p[:, [0, 2]] * 1000.0, axis=1)
        wall = lambda profile: np.interp(p[:, 1] * 1000.0, profile[:, 1], profile[:, 0])
        self.assertTrue((radius - wall(inside) > 0.4).all())
        # Both ends must seat inside the outer wall for the full circumference.
        gap = radius - wall(outside)
        self.assertTrue((gap[:25] < 0.0).all() and (gap[-25:] < 0.0).all())
        for p, n, uv, faces, lm in (
            china.cup((0.0, 0.0, 0.0), 0.0, (0.0, 0.0, 1.0, 1.0)),
            china.saucer((0.0, 0.0, 1.0, 1.0)),
        ):
            a, b, c = p[faces].transpose(1, 0, 2)
            facing = np.einsum("ij,ij->i", np.cross(b - a, c - a), n[faces].mean(axis=1))
            self.assertTrue((facing > 0.0).all())
            self.assertTrue(np.allclose(np.linalg.norm(n, axis=1), 1.0))
            self.assertTrue(uv[:, 0].min() >= 0.5 and uv[:, 1].max() <= 0.5)
            self.assertTrue(lm.min() >= 0.0 and lm.max() <= 1.0)

    def test_tea_envelopes_are_sealed_with_and_without_a_stock_material(self):
        for stock in (False, True):
            parts = pantry.packet(stock)
            self.assertEqual(len(parts), 2 if stock else 1)
            p, n, uv, tri, lm = combine(parts)
            _, vertices = np.unique(p.round(6), axis=0, return_inverse=True)
            faces = vertices.ravel()[tri]
            edges = faces[:, [[0, 1], [1, 2], [2, 0]]].reshape(-1, 2)
            keys, counts = np.unique(np.sort(edges, axis=1), axis=0, return_counts=True)
            self.assertTrue((counts == 2).all())
            self.assertTrue((keys[:, 0] != keys[:, 1]).all())
            self.assertTrue((lm > 0.0).all() and (lm < 1.0).all())
            self.assertTrue((uv > 0.0).all() and (uv < 1.0).all())
            self.assertTrue(np.allclose(np.linalg.norm(n, axis=1), 1.0))

    def test_baked_visibility_stays_linear_and_optional(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            (root / "layout.json").write_text(json.dumps({"1": [0.5, 0.5, 0.25, 0.25]}))
            for name in ("bounce", "skylight"):
                np.save(root / f"{name}.npy", np.full((32, 32, 3), 27.0, np.float16))
            np.save(root / "visibility.npy", np.full((32, 32), 0.25, np.float16))
            charts = scene.irradiance(root, root, layer=1)
            extra = scene.irradiance(root, root, layer=2)
            self.assertNotEqual(charts["1"]["texture"], extra["1"]["texture"])
            self.assertTrue((root / "textures/room_gi_close2.png").is_file())
            self.assertAlmostEqual(charts["1"]["scale"], 54.0, places=3)
            with Image.open(root / "textures/room_gi_close.png") as im:
                self.assertEqual(im.getpixel((18, 18)), (255, 255, 255, 64))
                self.assertEqual(im.getpixel((0, 0)), (0, 0, 0, 255))
            np.save(root / "visibility.npy", np.ones((16, 16)))
            with self.assertRaises(ValueError):
                scene.irradiance(root, root, layer=1)

    def test_curved_edge_respects_lightmap_and_uv_seams(self):
        # 45 degree arc split at a UV seam. One side is a hard flat cap.
        edge = [np.sqrt(0.5), 0, np.sqrt(0.5)]
        p = np.array([[1, 0, 0], edge, [1, 1, 0], [1, 0, 0], edge, [0, 0, 0]], float)
        n = np.array([[1, 0, 0], edge, [1, 0, 0], [0, 1, 0], [0, 1, 0], [0, 1, 0]], float)
        uv = np.array([[0, 0], [1, 0], [0, 0.4], [0.2, 1], [0.7, 1], [0.5, 0.5]])
        lightmap = 1 - uv
        face = np.array([[0, 2, 1], [3, 4, 5]])
        pos, normal, tex, faces, lm = curves.subdivide(p, n, uv, face, lightmap)
        self.assertEqual(faces.shape, (8, 3))
        self.assertEqual(pos.shape, (12, 3))
        mid = np.flatnonzero(
            np.isclose(pos[:, 0], np.cos(np.pi / 8))
            & np.isclose(pos[:, 2], np.sin(np.pi / 8))
            & np.isclose(pos[:, 1], 0)
        )
        self.assertEqual(len(mid), 2)
        np.testing.assert_allclose(pos[mid[0]], pos[mid[1]])
        self.assertAlmostEqual(normal[mid[0]] @ normal[mid[1]], 0.0)
        self.assertGreater(abs(tex[mid[0], 1] - tex[mid[1], 1]), 0.9)
        np.testing.assert_allclose(lm, 1 - tex)
        self.assertEqual(curves.subdivide(p, n, uv, face, None)[4], None)

    def test_leaded_glass_rim_joins_and_geometry_is_consistent(self):
        v = np.linspace(0.01, 0.95, 19)
        edge, normals = lamp.project(0.0, v)
        repeated, normals2 = lamp.project(8.0, v)
        np.testing.assert_allclose(edge, repeated, atol=1e-7)
        np.testing.assert_allclose(normals, normals2, atol=1e-7)
        sections = dict(lamp.Shade().assemble().sections())
        self.assertEqual(sections.keys(), lamp.GLASS.keys() | lamp.METAL.keys())
        for name, (p, n, uv, f, _) in sections.items():
            self.assertTrue(np.isfinite(p).all(), name)
            np.testing.assert_allclose(np.linalg.norm(n, axis=1), 1.0, atol=1e-5)
            self.assertTrue(((0 <= uv) & (uv <= 1)).all(), name)
            a, b, c = p[f].transpose(1, 0, 2)
            facing = (np.cross(b - a, c - a) * n[f].mean(axis=1)).sum(axis=1)
            self.assertGreater(np.min(facing), 0.0, name)

    def test_generated_mesh_wide_indices_and_slots(self):
        with tempfile.TemporaryDirectory() as temp:
            file = Path(temp) / "test.glb"
            sections = []
            for size in (3, 65537):
                p = np.zeros((size, 3))
                p[0, 0] = p[-1, 2] = 1
                normals = np.tile([0.0, 1.0, 0.0], (size, 1))
                tex = p[:, [0, 2]]
                sections.append((p, normals, tex, np.array([[0, 1, size - 1]]), 1 - tex))
            write_mesh(file, sections)
            for name, slot in (("NORMAL", 1), ("TEXCOORD_0", 2), ("TEXCOORD_1", 4)):
                meshes = geometry(file, name)
                self.assertEqual(len(meshes), 2)
                for source, (p, faces, attrib) in zip(sections, meshes):
                    np.testing.assert_allclose(attrib, source[slot])
                    np.testing.assert_array_equal(faces, source[3])
                self.assertEqual([part[1].dtype.itemsize for part in meshes], [2, 4])

    def test_each_gi_receiver_including_gutter_stays_on_one_page(self):
        areas = {i: 1 + (i * 17) % 100 for i in range(613)}
        layout = atlas_layout(areas, 8192, 13)
        self.assertEqual(areas.keys(), layout.keys())
        rectangles = []
        for u, v, x, y in layout.values():
            w, h, left, top = (round(f * 8192) for f in (u, v, x, y))
            x0, y0, x1, y1 = left - 13, top - 13, left + w + 13, top + h + 13
            self.assertGreaterEqual(min(x0, y0), 0)
            self.assertLessEqual(max(x1, y1), 8192)
            self.assertEqual(x0 // 4096, (x1 - 1) // 4096)
            self.assertEqual(y0 // 4096, (y1 - 1) // 4096)
            self.assertTrue(all(x1 <= l or x0 >= r or y1 <= t or y0 >= b for l, t, r, b in rectangles))
            rectangles.append((x0, y0, x1, y1))
        with self.assertRaises(ValueError):
            atlas_layout(areas, 8194, 10)
        with self.assertRaises(ValueError):
            atlas_layout({1: float("inf")}, 1024, 4)

    def test_named_closeups_keep_blockers_and_reject_unknowns(self):
        objs = [{"id": 2, "name": "Window"}, {"id": 3, "name": "Cup"}, {"id": 4, "name": "Wall"}]
        areas = {3: 0.3, 4: 17.0}
        self.assertEqual(select_receivers(objs, areas, {"Cup": 10}), {3: 10})
        self.assertEqual(len(objs), 3)
        for selection in ({}, {"Gone": 1}, {"Window": 1}, {"Cup": -1}, {"Cup": float("nan")}):
            with self.assertRaises(ValueError):
                select_receivers(objs, areas, selection)
        with self.assertRaises(ValueError):
            select_receivers(objs + [{"id": 5, "name": "Cup"}], {**areas, 5: 1}, {"Cup": 1})

    def test_gi_pages_have_distinct_ids_and_per_chart_dynamic_range(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            layout = {"3": [0.25, 0.25, 0.125, 0.125], "4": [0.25, 0.25, 0.625, 0.125]}
            (root / "layout.json").write_text(json.dumps(layout))
            pixels = np.ones((32, 32, 3), np.float16)
            pixels[:, 16:, :] *= 18.0
            np.save(root / "bounce.npy", pixels)
            np.save(root / "skylight.npy", pixels)
            a = scene.irradiance(root, root)
            b = scene.irradiance(root, root, layer=1)
            self.assertNotEqual(a["3"]["texture"], b["3"]["texture"])
            self.assertEqual(a["3"]["texture"], a["4"]["texture"])
            self.assertAlmostEqual(a["3"]["scale"], 2.0, places=3)
            self.assertAlmostEqual(a["4"]["scale"], 36.0, places=3)
            meta = tomllib.loads((root / "textures/room_gi.png.meta").read_text())
            self.assertEqual(meta["texture"], {"texture_type": "lightmap"})
            with Image.open(root / "textures/room_gi.png") as im:
                self.assertEqual(im.getpixel((3, 3)), (255, 255, 255))
                self.assertEqual(im.getpixel((20, 4)), (255, 255, 255))
                self.assertEqual(im.getpixel((15, 15)), (0, 0, 0))
            layout["4"][2] = 0.8
            (root / "layout.json").write_text(json.dumps(layout))
            with self.assertRaises(ValueError):
                scene.irradiance(root, root)


if __name__ == "__main__":
    unittest.main()

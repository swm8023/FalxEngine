"""Shared v2 scene samples for the one-time migration and attachment consumers."""
from contextlib import redirect_stderr, redirect_stdout
import io
from pathlib import Path
import sys
import tempfile
import tomllib
import unittest

from ecs_scene import CUBE, DEFAULT_MATERIAL


HEADER = '''format = "falx.ecs"
version = 2
kind = "scene"
uid = "66f6a102-569a-5a83-a8ec-7a50aeb9fc45"
name = "Four receivers"
next_id = 10
'''
RENDERER = (f'mesh = "{CUBE}", cast_shadow = true, receive_shadow = false, render_layer_mask = 1, '
            f'material_overrides = [{{ slot = "main", lod = 0, material = "{DEFAULT_MATERIAL}" }}]')
TEXTURE = "02e190e2-6e96-54b2-84a4-dbee6f324553"  # After the Rain's lightmap/street
CHART = f'texture = "{TEXTURE}", uv_transform = [0.5, 0.25, 0.125, 0.0], scale = 3.125e+0'
BAKED = '[1.0,0.0,0.0,0.0, 0.0,1.0,0.0,0.0, 0.0,0.0,1.0,0.0, 2.0,3.0,4.0,1.0]'
PLANE = '[0.0, 1.0, 0.0, -0.375]'


def receiver(entity, order, renderer, *attachments):
    return f'''
[[entities]]
id = {entity}
[entities.components]
"falx.name" = {{ value = "Receiver #{entity}" }}
"falx.hierarchy" = {{ order = {order} }}
"falx.transform" = {{ version = 1, translation = [2.0, 3.0, 4.0], rotation = [0.0, 0.0, 0.0], scale = [1.0, 1.0, 1.0] }}
"falx.mesh_renderer" = {{ {renderer} }} # keep the LOD 0 override
''' + "".join(line + "\n" for line in attachments)


# Both samples can be used directly as .scene.toml files in downstream tests.
LEGACY_SCENE = (
    HEADER + receiver(3, 0, RENDERER)
    + receiver(5, 1, f'{RENDERER}, lightmap = {{ {CHART}, dual_state = false }}')
    + receiver(7, 2, f'reflection_plane = {PLANE}, {RENDERER}')
    + receiver(9, 3, f'{RENDERER}, "lightmap" = {{ {CHART}, dual_state = true, baked_model = {BAKED} }}, '
                     f'"reflection_plane" = {PLANE}')
)
REFLECTION = f'"falx.planar_reflection" = {{ version = 1, plane = {PLANE} }}'
MIGRATED_SCENE = (
    HEADER + receiver(3, 0, RENDERER)
    + receiver(5, 1, RENDERER, f'"falx.lightmap" = {{ version = 1, {CHART}, dual_state = false }}')
    + receiver(7, 2, RENDERER, REFLECTION)
    + receiver(9, 3, RENDERER,
               f'"falx.lightmap" = {{ version = 1, {CHART}, dual_state = true, baked_model = {BAKED} }}',
               REFLECTION)
)


class MigrationTests(unittest.TestCase):
    def setUp(self):
        work = Path(__file__).resolve().parents[2] / "build/verification/ecs-cell-layout"
        work.mkdir(parents=True, exist_ok=True)
        scratch = tempfile.TemporaryDirectory(dir=work)
        self.addCleanup(scratch.cleanup)
        self.root = Path(scratch.name)
        self.project = self.root / "office"
        self.scene = self.project / "assets/scenes/sublevels/room.scene.toml"
        self.scene.parent.mkdir(parents=True)

    def run_tool(self, *args, status=0):
        from migrate_cell_components import main
        log = io.StringIO()
        with redirect_stdout(log), redirect_stderr(log):
            result = main([str(arg) for arg in args])
        self.assertEqual(result, status, log.getvalue())
        return log.getvalue()

    def test_check_then_write_four_combinations_twice(self):
        source = LEGACY_SCENE.replace("\n", "\r\n").encode()
        self.scene.write_bytes(source)
        ui = self.scene.with_name("overlay.ui.toml")
        ui.write_bytes(b"# unrelated UI")
        log = self.run_tool("--check", "--diff", self.project, status=1)
        self.assertIn("room.scene.toml", log)
        self.assertIn('+"falx.lightmap"', log)
        self.assertIn('+"falx.planar_reflection"', log)
        self.assertEqual(self.scene.read_bytes(), source)
        self.run_tool("--write", self.project)
        result = self.scene.read_bytes()
        self.assertEqual(tomllib.loads(result.decode()), tomllib.loads(MIGRATED_SCENE))
        self.assertNotIn(b"\n", result.replace(b"\r\n", b""))
        self.assertEqual(result.count(b"# keep the LOD 0 override"), 4)
        self.assertEqual(result.count(b"3.125e+0"), 2)
        self.assertIn(receiver(3, 0, RENDERER).replace("\n", "\r\n").encode(), result)
        stamp = self.scene.stat().st_mtime_ns
        self.run_tool("--write", self.project)
        self.run_tool("--check", self.project)
        self.assertEqual((self.scene.read_bytes(), self.scene.stat().st_mtime_ns), (result, stamp))
        self.assertEqual(ui.read_bytes(), b"# unrelated UI")

    @unittest.skipUnless(sys.platform == "win32", "Windows file permissions")
    def test_write_preserves_source_permissions(self):
        import subprocess
        from migrate_cell_components import WORK, _write

        # The project inherits its directory permissions. On Python 3.13+
        # TemporaryDirectory uses a private ACL for the staging directory.
        with tempfile.NamedTemporaryFile(dir=WORK, delete=False) as file:
            file.write(LEGACY_SCENE.encode())
        path = Path(file.name)
        self.addCleanup(path.unlink, missing_ok=True)
        before = subprocess.check_output(["icacls.exe", str(path)])
        _write({path: (path.read_bytes(), MIGRATED_SCENE.encode())})
        self.assertEqual(path.read_bytes(), MIGRATED_SCENE.encode())
        self.assertEqual(subprocess.check_output(["icacls.exe", str(path)]), before)

    def test_expanded_tables_comments_and_omitted_defaults(self):
        self.scene.write_bytes((HEADER + f'''
[[entities]]
id = 4
[entities.components."falx.mesh_renderer"]
version = 1
mesh = "{CUBE}"
# Plane in local space
reflection_plane = [
    0.0, 1.0, 0.0, -0.375, # desk top
]
cast_shadow = true # explicit
[entities.components."falx.mesh_renderer".lightmap] # single state
texture = "{TEXTURE}"
uv_transform = [0.5, 0.25, 0.125, 0.0]
scale = 3.125e+0
[entities.components."falx.name"]
value = 'reflection_plane = [1,2,3,4] # literal'
''').encode())
        self.run_tool("--write", self.project)
        text = self.scene.read_text(encoding="utf8")
        c = tomllib.loads(text)["entities"][0]["components"]
        self.assertEqual(c["falx.mesh_renderer"], dict(version=1, mesh=CUBE, cast_shadow=True))
        self.assertEqual(c["falx.lightmap"], tomllib.loads('v = { version = 1, ' + CHART + ' }')["v"])
        self.assertEqual(c["falx.planar_reflection"], tomllib.loads(REFLECTION)["falx.planar_reflection"])
        self.assertIn("# Plane in local space", text)
        self.assertIn("# desk top", text)
        self.assertIn("# single state", text)
        self.assertIn("cast_shadow = true # explicit", text)
        self.assertIn("value = 'reflection_plane = [1,2,3,4] # literal'", text)

    def test_inline_chart_in_expanded_renderer_and_nested_arrays(self):
        source = HEADER + f'''
[[entities]]
id = 2
[entities.components.'falx.mesh_renderer']
mesh = "{CUBE}"
lightmap = {{ {CHART} }} # indirect
material_overrides = [
    {{slot = "metal #, }}", material = "{DEFAULT_MATERIAL}"}}, # base layer
]
'''
        self.scene.write_bytes(source.encode())
        self.run_tool("--write", self.project)
        result = self.scene.read_text(encoding="utf8")
        self.assertIn("# indirect", result)
        self.assertIn(source[source.index("material_overrides"):], result)
        c = tomllib.loads(result)["entities"][0]["components"]
        self.assertEqual(c["falx.lightmap"], tomllib.loads('v = { version = 1, ' + CHART + ' }')["v"])
        self.assertNotIn("lightmap", c["falx.mesh_renderer"])

    def test_matching_component_is_kept_only_once(self):
        existing = REFLECTION.replace("version = 1, ", "") + " # already independent"
        self.scene.write_bytes((LEGACY_SCENE + existing + "\n").encode())
        self.run_tool("--write", self.project)
        text = self.scene.read_text(encoding="utf8")
        self.assertIn(existing, text)
        self.assertEqual(text.count('"falx.planar_reflection"'), 2)
        self.assertNotIn("reflection_plane", text)

    def test_conflicts_stop_the_whole_write_before_any_project_changes(self):
        self.scene.write_bytes(LEGACY_SCENE.encode())
        second = self.root / "other"
        files = [self.scene]
        for component, extra in [
            ("falx.lightmap", f'"falx.lightmap" = {{ version = 1, {CHART}, dual_state = false }}'),
            ("falx.planar_reflection", REFLECTION.replace("-0.375", "0.0")),
        ]:
            bad = second / "assets" / f"{component}.scene.toml"
            bad.parent.mkdir(exist_ok=True, parents=True)
            bad.write_bytes((LEGACY_SCENE + extra + "\n").encode())
            files.append(bad)
        before = [p.read_bytes() for p in files]
        for mode in ("--check", "--write"):
            log = self.run_tool(mode, self.project, second, status=2)
            for bad in files[1:]:
                self.assertIn("other", log)
                self.assertIn(bad.name, log)
            self.assertIn("entity 9", log)
            self.assertIn("conflict", log)
            self.assertEqual([p.read_bytes() for p in files], before)

    def test_report_all_conflicting_entities_including_missing_or_mistyped_defaults(self):
        renderer = f'{RENDERER}, lightmap = {{ {CHART}, dual_state = false }}'
        source = HEADER + "".join(
            receiver(i, i - 1, renderer, f'"falx.lightmap" = {{ {CHART}{extra} }}')
            for i, extra in enumerate(("", ", dual_state = 0", ", dual_state = false, version = 2"), 1)
        )
        self.scene.write_bytes(source.encode())
        log = self.run_tool("--write", self.project, status=2)
        for i in (1, 2, 3):
            self.assertIn(f"entity {i}", log)
        self.assertEqual(self.scene.read_bytes(), source.encode())

    def test_invalid_source_blocks_writes(self):
        self.scene.write_bytes(LEGACY_SCENE.encode())
        other = self.scene.with_name("broken.scene.toml")
        for source in ["malformed [", LEGACY_SCENE.replace("version = 2", "version = 1"),
                       LEGACY_SCENE.replace(PLANE, "[0, 1, 0]"),
                       LEGACY_SCENE.replace("dual_state = false", "version = 2")]:
            with self.subTest(source=source[:40]):
                other.write_bytes(source.encode())
                log = self.run_tool("--write", self.project, status=2)
                self.assertIn(other.name, log)
                self.assertEqual(self.scene.read_bytes(), LEGACY_SCENE.encode())
                self.assertEqual(other.read_bytes(), source.encode())


if __name__ == "__main__":
    unittest.main()

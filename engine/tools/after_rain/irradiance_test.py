"""Verify probe publication without launching Blender or touching the sample."""
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import irradiance


class ProbePublication(unittest.TestCase):
    def setUp(self):
        root = irradiance.WORK.parent / "lighting"
        root.mkdir(parents=True, exist_ok=True)
        scratch = tempfile.TemporaryDirectory(dir=root)
        self.addCleanup(scratch.cleanup)
        self.work = Path(scratch.name)
        self.grid = self.work / "test.hdr.irradiance.bin"
        self.capture = self.work / "test.hdr.reflections.bin"
        self.rig = self.work / "lights.json"
        self.rig.write_text(json.dumps(dict(mixed_lights=["shop_pendant"], exclude=["door"])))
        for src in ("test.hdr", "after_rain.blend", "export.json"):
            (self.work / src).write_bytes(b"source")
        paths = patch.multiple(irradiance, WORK=self.work, VOLUME=self.grid, REFLECTIONS=self.capture,
                               STREET=self.work / "test.hdr", EXPORT=self.work / "export.json")
        paths.start()
        self.addCleanup(paths.stop)
        key = patch.object(irradiance, "fingerprint", return_value="a" * 64)
        self.source = key.start()
        self.addCleanup(key.stop)

    def render(self, args, *, check, cwd, env):
        self.assertTrue(check)
        self.assertEqual(cwd, self.work)
        self.assertEqual(Path(env["OPTIX_CACHE_PATH"]), self.work / "optix")
        data = args[args.index("--") + 1:]
        self.assertEqual(data[data.index("--exclude") + 1], "door")
        self.assertEqual(data[data.index("--mixed-light") + 1], "shop_pendant")
        expected = 4 if "yard_threshold" in data else 3
        self.assertEqual(data.count("--probe"), expected if data[0] == "reflections" else 0)
        prefix = "FLXRCP0" if data[0] == "reflections" else "FLXIRR0"
        Path(data[1]).write_text(prefix + ("2" if "--switch-light" in data else "1"))

    def test_bake_publishes_both_and_new_export_invalidates_both(self):
        with patch.object(irradiance.subprocess, "run", self.render):
            irradiance.bake(quality="preview")
        self.assertEqual(self.grid.read_text(), "FLXIRR02")
        self.assertEqual(self.capture.read_text(), "FLXRCP02")
        irradiance.invalidate(self.source())
        for path in (self.grid, self.capture):
            self.assertTrue(irradiance.probe_current(path, self.source()))
            self.assertEqual(irradiance._settings(path, self.source())["quality"], "preview")
        irradiance.invalidate("b" * 64)
        for path in (self.grid, self.capture):
            self.assertFalse(path.exists())
            self.assertTrue((self.work / "previous" / path.name).is_file())
            self.assertTrue((self.work / "previous" / (path.name + ".json")).is_file())

    def test_source_texture_change_invalidates_in_flight_bake(self):
        self.source.side_effect = ["a" * 64, "b" * 64]
        with patch.object(irradiance.subprocess, "run", self.render):
            with self.assertRaisesRegex(RuntimeError, "inputs changed"):
                irradiance.bake()
        self.assertFalse(self.grid.exists())
        self.assertFalse(self.capture.exists())

    def test_publish_inherits_output_directory_and_supports_republishing(self):
        targets = (self.grid, self.capture)
        files = [f for path in targets for f in (path, irradiance._record(path))]
        replace = Path.replace
        installed = []

        def observe(src, dest):
            if dest in files:
                self.assertEqual(src.parent, dest.parent)
                self.assertNotEqual(src, dest)
                installed.append(dest)
            return replace(src, dest)

        with patch.object(Path, "replace", observe), patch.object(irradiance.subprocess, "run", self.render):
            irradiance.bake()
            before = [path.read_bytes() for path in files]
            snapshot = irradiance._snapshot(irradiance.STREET, self.work / "after_rain.blend",
                                            self.rig, irradiance.EXPORT)
            irradiance.publish([(path, path) for path in targets], self.source(), snapshot)
        self.assertEqual(installed, files * 2)
        self.assertEqual([path.read_bytes() for path in files], before)
        self.assertFalse(list(self.work.glob("*.part")))

    def test_copy_failure_leaves_neither_partial_publication_nor_temporary_files(self):
        self.grid.write_bytes(b"old grid")
        self.capture.write_bytes(b"old reflections")
        copy = irradiance.shutil.copyfileobj

        def fail(src, dest):
            if Path(src.name).name == self.grid.name:
                dest.write(b"incomplete")
                raise OSError("disk full")
            copy(src, dest)

        with (patch.object(irradiance.subprocess, "run", self.render),
              patch.object(irradiance.shutil, "copyfileobj", fail),
              self.assertRaisesRegex(OSError, "disk full")):
            irradiance.bake()
        self.assertEqual(self.grid.read_bytes(), b"old grid")
        self.assertEqual(self.capture.read_bytes(), b"old reflections")
        self.assertFalse(list(self.work.glob("*.bin.json")))
        self.assertFalse(list(self.work.glob("*.part")))

    def test_single_capture_can_stand_alone_but_cannot_mismatch_a_pair(self):
        with patch.object(irradiance.subprocess, "run", self.render):
            irradiance.bake(only="irradiance", single_state=True)
            irradiance.invalidate(self.source())
            self.assertTrue(self.grid.is_file())
            with self.assertRaisesRegex(RuntimeError, "states differ"):
                irradiance.bake(only="reflections")
            self.assertFalse(self.capture.exists())
            irradiance.bake(only="reflections", single_state=True)
        # Simulate independently copied, valid outputs for different states.
        irradiance.stamp_probe(self.capture, self.source(), dict(single_state=False))
        irradiance.invalidate(self.source())
        self.assertFalse(self.grid.exists())
        self.assertFalse(self.capture.exists())

    def test_tampered_probe_is_retired_without_losing_the_other(self):
        with patch.object(irradiance.subprocess, "run", self.render):
            irradiance.bake()
        self.grid.write_bytes(b"truncated")
        irradiance.invalidate(self.source())
        self.assertFalse(self.grid.exists())
        self.assertTrue(irradiance.probe_current(self.capture, self.source()))

    def test_input_change_during_bake_cannot_publish_stale_data(self):
        def update_scene(*args, **kwargs):
            self.render(*args, **kwargs)
            self.rig.write_text("{}")

        with patch.object(irradiance.subprocess, "run", update_scene):
            with self.assertRaisesRegex(RuntimeError, "inputs changed"):
                irradiance.bake(only="reflections")
        self.assertFalse(self.grid.exists())
        self.assertFalse(self.capture.exists())

    def test_single_state_from_old_blender_cannot_replace_requested_dual(self):
        def old_render(args, **kwargs):
            self.render(args, **kwargs)
            Path(args[args.index("--") + 2]).write_bytes(b"FLXIRR01")

        with patch.object(irradiance.subprocess, "run", old_render):
            with self.assertRaisesRegex(RuntimeError, "state count"):
                irradiance.bake()
        self.assertFalse(self.grid.exists())

    def test_publish_rechecks_the_other_capture_after_a_long_bake(self):
        def publish_other(args, **kwargs):
            self.render(args, **kwargs)
            self.capture.write_bytes(b"FLXRCP01")
            irradiance.stamp_probe(self.capture, self.source(), dict(single_state=True))

        with patch.object(irradiance.subprocess, "run", publish_other):
            with self.assertRaisesRegex(RuntimeError, "states differ"):
                irradiance.bake(only="irradiance")
        self.assertFalse(self.grid.exists())
        self.assertEqual(self.capture.read_bytes(), b"FLXRCP01")

    def test_both_tools_use_the_same_switch_group_unless_disabled(self):
        for single in (False, True):
            with patch.object(irradiance.subprocess, "run", side_effect=self.render) as run:
                irradiance.bake(single_state=single)
            self.assertEqual(run.call_count, 2)
            for call in run.call_args_list:
                args = call.args[0]
                switches = [args[i+1] for i, key in enumerate(args) if key == "--switch-light"]
                self.assertEqual(switches, [] if single else ["shop_pendant"])

    def test_courtyard_capture_keeps_the_light_switch_and_irradiance_intact(self):
        self.rig.write_text(json.dumps(dict(mixed_lights=["shop_pendant", "yard_threshold"],
                                            exclude=["door", "doorway_bounce"])))
        for single in (False, True):
            with patch.object(irradiance.subprocess, "run", side_effect=self.render) as run:
                irradiance.bake(single_state=single)
                before = self.grid.read_bytes(), self.grid.stat().st_mtime_ns
                irradiance.bake(only="reflections", single_state=single)
            self.assertEqual(run.call_count, 3)
            self.assertEqual(before, (self.grid.read_bytes(), self.grid.stat().st_mtime_ns))
            settings = irradiance._settings(self.capture, self.source())
            self.assertEqual(settings["single_state"], single)
            self.assertEqual(settings["switch_lights"], [] if single else ["shop_pendant"])
            self.assertTrue(settings["camera_only_mixed_emission"])
            self.assertEqual(settings["extra"].count("--probe"), 4)
            self.assertEqual(tuple(map(float, settings["extra"][-12:])), irradiance.COURTYARD)

    def test_failed_bake_preserves_valid_outputs(self):
        def fail_second(args, **kwargs):
            if "reflections" in args:
                raise RuntimeError("Cycles failed")
            self.render(args, **kwargs)

        self.grid.write_bytes(b"valid")
        with patch.object(irradiance.subprocess, "run", side_effect=fail_second):
            with self.assertRaisesRegex(RuntimeError, "Cycles failed"):
                irradiance.bake()
        self.assertEqual(self.grid.read_bytes(), b"valid")
        self.assertFalse(self.capture.exists())


if __name__ == "__main__":
    unittest.main()

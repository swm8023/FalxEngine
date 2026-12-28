"""Capture static Cycles panoramas for Falx box-projected local reflections.

blender -b --disable-autoexec scene.blend --python-exit-code 1 \
    --python engine/tools/bake_reflections.py -- street.hdr.reflections.bin \
    --probe 0 0 1 -2 -2 -.2 2 2 3 .25 1 1 --exclude Door

Probe tuples are centre xyz, box minimum xyz, box maximum xyz, inner fade
distance, linear gain and influence weight, in Blender world coordinates.
The engine cooker filters the linear panoramas into roughness levels.
"""
import argparse
from contextlib import ExitStack
import math
import os
from pathlib import Path
import struct
import sys
import tempfile

import bpy
import numpy as np

# Blender may ignore PYTHONDONTWRITEBYTECODE in a factory background run.
sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parent))
from bake_irradiance import _configure_device, _lighting_groups, _set


def _probe(values):
    p = np.asarray(values, dtype=float)
    if p.shape != (12,) or not np.isfinite(p).all():
        raise ValueError("Expected twelve finite probe values")
    center, lo, hi = p[:3], p[3:6], p[6:9]
    fade, gain, weight = p[9:]
    if (not (np.all(lo < center) and np.all(center < hi))
            or np.abs(p[:9]).max() > 1e8 or np.min(hi - lo) < 1e-4
            or not 0 < fade <= 1e6 or not 0 <= gain <= 256 or not 0 <= weight <= 256):
        raise ValueError("Expected an interior capture, positive fade, nonnegative weight and gain")
    # Reversing Blender Y also exchanges the low and high Falx Z bounds.
    return struct.pack("<12f", center[0], center[2], -center[1], gain,
                       lo[0], lo[2], -hi[1], fade, hi[0], hi[2], -lo[1], weight)


def _capture(scene, path, width):
    result = bpy.ops.render.render(write_still=True, scene=scene.name)
    if "FINISHED" not in result:
        raise RuntimeError(f"Cycles capture failed: {result}")
    image = bpy.data.images.load(str(path), check_existing=False)
    try:
        if tuple(image.size) != (width, width // 2):
            raise ValueError("Unexpected panorama dimensions")
        pixels = np.empty((width // 2, width, 4), dtype=np.float32)
        image.pixels.foreach_get(pixels.ravel())
        rgb = pixels[::-1, :, :3]
        if not np.isfinite(rgb).all():
            raise ValueError("Cycles returned non-finite probe radiance")
        return np.clip(rgb, 0, 65504).astype("<f2").tobytes()
    finally:
        bpy.data.images.remove(image)


def bake_reflections(output_path, *, probes, width=512, size=256, samples=64,
                     mixed_lights=None, exclude=(), switch_lights=(), device=None, scene=None):
    """Keep lit surfaces and the World, omit direct images of mixed lights.

    Explicitly exclude animated geometry, dynamic lights and the corresponding
    emissive meshes. Mixed lights remain active for wall and sky illumination.
    """
    scene = scene or bpy.context.scene
    if bpy.context.mode != "OBJECT" or scene != bpy.context.scene:
        raise ValueError("Activate the source scene in Object Mode before baking")
    if (not 1 <= len(probes) <= 8 or not 1 <= samples <= 1_000_000
            or not 32 <= width <= 1024 or width & (width - 1)
            or not 16 <= size <= min(width, 512) or size & (size - 1)):
        raise ValueError("Invalid probe count, samples or power-of-two dimensions")
    descriptors = [_probe(p) for p in probes]
    mixed, excluded, switches = _lighting_groups(scene, mixed_lights, exclude, switch_lights)

    path = Path(output_path).resolve()
    path.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=path.parent) as tmp, ExitStack() as stack:
        exr = Path(tmp) / "capture.exr"
        _set(stack, scene.render, engine="CYCLES", filepath=str(exr),
             resolution_x=width, resolution_y=width // 2, resolution_percentage=100,
             pixel_aspect_x=1., pixel_aspect_y=1., use_border=False, use_multiview=False,
             use_compositing=False, use_sequencer=False, film_transparent=False,
             use_motion_blur=False, use_file_extension=True)
        # Changing the file format implicitly changes which color modes and
        # bit depths Blender permits. Restore the original format first.
        settings = scene.render.image_settings
        for key in ("color_mode", "color_depth", "file_format"):
            stack.callback(setattr, settings, key, getattr(settings, key))
        settings.file_format = "OPEN_EXR"
        settings.color_depth = "32"
        settings.color_mode = "RGB"
        _set(stack, scene.cycles, samples=samples, seed=0, use_animated_seed=False,
             use_denoising=samples >= 16)
        _configure_device(stack, scene, device)
        for name in excluded:
            _set(stack, scene.objects[name], hide_render=True)
        for name in mixed - excluded:
            _set(stack, scene.objects[name], visible_camera=False)
        camera = bpy.data.cameras.new("Falx equirectangular capture")
        stack.callback(bpy.data.cameras.remove, camera)
        camera.type = "PANO"
        camera.panorama_type = "EQUIRECTANGULAR"
        camera.clip_start = .01
        camera.clip_end = 1e6
        obj = bpy.data.objects.new(camera.name, camera)
        stack.callback(bpy.data.objects.remove, obj, do_unlink=True)
        scene.collection.objects.link(obj)
        _set(stack, scene, camera=obj)
        # +X is forward, +Z is up, -Y is right. This matches equirect_uv()
        # in the Falx IBL cooker after converting coordinates to (x,z,-y).
        obj.rotation_euler = (math.pi / 2, 0, -math.pi / 2)
        # Only the EXR belongs in the private scratch directory. On Windows
        # a rename would carry its restricted permissions into the asset tree.
        with tempfile.NamedTemporaryFile(dir=path.parent, suffix=".part", delete=False) as out:
            output = Path(out.name)
            stack.callback(output.unlink, missing_ok=True)
            magic = b"FLXRCP02" if switches else b"FLXRCP01"
            out.write(struct.pack("<8sIII", magic, len(probes), size, width))
            for descriptor in descriptors:
                out.write(descriptor)
            for state in range(2 if switches else 1):
                if state:
                    print(f"Alternate reflections, switching off {sorted(switches)}", flush=True)
                    for name in switches:
                        _set(stack, scene.objects[name], hide_render=True)
                for i, probe in enumerate(probes):
                    obj.location = probe[:3]
                    bpy.context.view_layer.update()
                    print(f"Falx reflection {i+1}/{len(probes)} at {tuple(obj.location)}", flush=True)
                    out.write(_capture(scene, exr, width))
        os.replace(output, path)
    print(f"Falx local reflections {path}", flush=True)
    return path


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("output_path")
    parser.add_argument("--probe", dest="probes", action="append", type=float, nargs=12, required=True)
    parser.add_argument("--width", type=int, default=512)
    parser.add_argument("--size", type=int, default=256)
    parser.add_argument("--samples", type=int, default=64)
    parser.add_argument("--device", choices=["CPU", "OPTIX", "CUDA", "HIP", "METAL", "ONEAPI"])
    parser.add_argument("--exclude", action="append", default=[])
    parser.add_argument("--switch-light", dest="switch_lights", action="append", default=[])
    lights = parser.add_mutually_exclusive_group()
    lights.add_argument("--mixed-light", dest="mixed_lights", action="append")
    lights.add_argument("--all-static", dest="mixed_lights", action="store_const", const=[])
    args = parser.parse_args(sys.argv[sys.argv.index("--") + 1:] if "--" in sys.argv else [])
    bake_reflections(**vars(args))


if __name__ == "__main__":
    main()

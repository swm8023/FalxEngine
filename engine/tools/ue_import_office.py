"""Convert build/office-raw to the ignored local Falx College Office project.

Python 3.11+, Pillow and numpy. Run after ue_export_office.py. Re-running
regenerates the example, including the scene; keep edits in a separate copy.
"""
import argparse
import json
import math
from pathlib import Path
import shutil
import struct
import tomllib
import uuid

ROOT = Path(__file__).resolve().parents[2]
RAW = ROOT / "build/office-raw"
PROJECT = ROOT / "examples/college-office"
# Calibrated against a single set of four views. The texture values and
# exposure units in UE and Falx are different, so this preset is opt-in.
OFFICE_POST = """
[post_process]
taa = true
history_weight = 0.9
ao = true
ao_full_res = true
ao_strength = 0.7
ao_radius = 0.48
exposure_mode = "manual"
exposure_ev = 0.08
bloom = true
bloom_threshold = 0.65
bloom_intensity = 0.35
bloom_radius = 1.4
vignette = true
vignette_strength = 0.16
chromatic = true
chromatic_strength = 0.16
chromatic_start = 0.5
grading = true
saturation = [0.82, 0.85, 1.0, 0.93]
contrast = [0.85, 0.85, 0.85, 0.85]
gain = [1.0, 1.02, 0.98, 1.0]
sharpen = true
sharpen_strength = 0.28
sharpen_limit = 0.055
"""
# UE viewport bookmarks 3, 7 and 4. Horizontal field of view is fixed for comparison.
VIEWS = {
    "fireplace": ([-778.17, 207.20, 200.74], -4.0, 92.52),
    "window": ([-625.17, 750.97, 122.57], 1.77, 180.03),
    "wide": ([-1051.61, 363.51, 146.18], -6.0, 56.72),
    "angle": ([-442., 310., 157.], .5, 130.),
}


def uid(name):
    return str(uuid.uuid5(uuid.NAMESPACE_URL, "falx:office:" + name))


def meters(p):
    return [p[0]/100, p[2]/100, p[1]/100]


def to_falx(t):
    # Same change of basis as UE's GLTFCoreUtilities. Falx applies fixed X,Y,Z.
    a, b, c, w = t["q"]
    x, y, z = -a, -c, -b
    sy = 2*(w*y - z*x)
    if abs(sy) >= 1 - 1e-12:
        rot = [2*math.atan2(x, w), math.copysign(math.pi/2, sy), 0]
    else:
        rot = [math.atan2(2*(w*x+y*z), 1-2*(x*x+y*y)), math.asin(sy),
               math.atan2(2*(w*z+x*y), 1-2*(y*y+z*z))]
    sx, sy, sz = t["s"]
    return meters(t["p"]), rot, [sx, sz, sy]


def camera(p, pitch, yaw):
    eye = meters(p)
    a, b = map(math.radians, (pitch, yaw))
    direction = [math.cos(a)*math.cos(b), math.sin(a), math.cos(a)*math.sin(b)]
    return dict(eye=eye, look_at=[x + 6*d for x, d in zip(eye, direction)],
                fov_y=2*math.atan(math.tan(math.radians(40))*9/16),
                near=0.04, far=200.0, is_main=True, exposure=1.0)


def slot_order(info, gltf):
    # glTF materials are deduplicated. Preserve distinct UE component overrides
    # even when two sections share the same default material.
    names = [(s or "").split(".")[-1] for s in info["slots"]]
    order = []
    for i, prim in enumerate(gltf["meshes"][0]["primitives"]):
        mi = prim.get("material")
        name = gltf["materials"][mi].get("name") if mi is not None else None
        order.append(names.index(name) if names.count(name) == 1 else i)
    return order


def glb_header(path):
    with path.open("rb") as f:
        magic, version, _, size, kind = struct.unpack("<4sIII4s", f.read(20))
        if (magic, version, kind) != (b"glTF", 2, b"JSON"):
            raise ValueError(f"Invalid GLB: {path}")
        return json.loads(f.read(size))


def fields(values):
    return "".join(f"{k} = {json.dumps(v, ensure_ascii=False, allow_nan=False)}\n"
                   for k, v in values.items() if v is not None)


def scene_header(project, scene_id, name):
    header = fields(dict(uid=scene_id, name=name))
    mode = project / "scripts/roam.rhai"
    ui = project / "assets/ui/roam.ui.toml"
    if mode.is_file() and ui.is_file():
        header += "\n[gameplay]\n" + fields(dict(
            game_mode=tomllib.loads(mode.with_suffix(".rhai.meta").read_text(encoding="utf8"))["uid"],
            initial_ui=tomllib.loads(ui.read_text(encoding="utf8"))["uid"],
        ))
    return header


class Scene:
    def __init__(self):
        self.rows = []
        self.groups = {}

    def add(self, name, pos=(0., 0., 0.), rot=(0., 0., 0.), scale=(1., 1., 1.),
            parent=None, visible=True, **components):
        index = len(self.rows) + 1
        item = dict(id=index, name=name, parent=parent, position=pos, rotation=rot,
                    scale=scale, visible=visible)
        row = "[[entities]]\n" + fields(item)
        for key, value in components.items():
            row += f"\n[entities.{key}]\n" + fields(value)
        self.rows.append(row)
        return index

    def group(self, name):
        if name not in self.groups:
            self.groups[name] = self.add(name)
        return self.groups[name]


def classify(name):
    name = name.lower()
    for label, tags in [
        ("Books", ("book0", "books0")),
        ("Lighting fixtures", ("light", "lamp", "chandelier", "candle", "fire")),
        ("Architecture", ("wall", "ceiling", "pillar", "floor", "panel", "door", "window", "stair")),
        ("Furniture", ("sofa", "table", "chair", "cabinet", "curtain", "carpet", "bookcase")),
        ("Art and plants", ("paint", "picture", "tree", "plant", "flower")),
    ]:
        if any(tag in name for tag in tags):
            return label
    return "Decorations"


def model_slots(data):
    orders = {}
    refs = set()
    for key, info in data["meshes"].items():
        order = slot_order(info, glb_header(RAW / info["file"]))
        orders[key] = order
        refs.update(info["slots"][i] for i in order if i < len(info["slots"]))
    for component in data["components"]:
        overrides = component["materials"]
        refs.update(overrides[i] for i in orders[component["mesh"]] if i < len(overrides))
        # Mirrored instances reverse winding. Falx currently chooses culling by
        # material, not per object, so keep both faces of their shared fabric.
        if any(math.prod(t["s"]) < 0 for t in component["transforms"]):
            for ref in overrides:
                if ref:
                    data["materials"][ref]["two_sided"] = True
    # GLB contains LOD0. Other LODs may include billboard slots without source art.
    materials = {k: v for k, v in data["materials"].items() if k in refs}
    unused = {rel for k, v in data["materials"].items() if k not in refs
              for rel in v["textures"].values()}
    missing = {rel for v in materials.values() for rel in v["textures"].values()
               if not (RAW / rel).is_file()}
    errors = [e for e in data["errors"] if e.split(": ", 1)[0] not in unused]
    if errors or missing:
        raise ValueError(f"Incomplete UE export: {errors}, missing {missing}")
    return orders, materials


def models(data, assets, materials, orders):
    for key, info in data["meshes"].items():
        src = RAW / info["file"]
        path = assets / info["file"]
        path.parent.mkdir(exist_ok=True, parents=True)
        order = orders[key]
        if not path.exists() or path.stat().st_mtime_ns != src.stat().st_mtime_ns:
            shutil.copy2(src, path)
        meta = fields(dict(uid=uid(key), importer_version=1, kind="model"))
        meta += "\n[model]\nscale = 1.0\ngenerate_tangents = true\n\n[model.material_overrides]\n"
        slots = info["slots"]
        meta += fields({f"slot_{i}": materials.get(slots[s])
                        for i, s in enumerate(order) if s < len(slots)})
        Path(str(path) + ".meta").write_text(meta, encoding="utf8")


def place(scene, data, orders, materials, report):
    for component in data["components"]:
        key = component["mesh"]
        slots = data["meshes"][key]["slots"]
        overrides = component["materials"]
        uids = []
        for slot in orders[key]:
            ref = overrides[slot] if slot < len(overrides) else None
            ref = ref or (slots[slot] if slot < len(slots) else None)
            if ref not in materials:
                raise ValueError(f"{key} material {ref} at index {slot} missing")
            uids.append(materials[ref])
        mesh_name = key.split(".")[-1]
        # The depth pass is opaque. Don't let invisible panes occlude the sun.
        transparent = any("BLEND_TRANSLUCENT" in data["materials"][s]["blend"] or
                          "BLEND_ADDITIVE" in data["materials"][s]["blend"] for s in overrides if s)
        renderer = dict(mesh=uid(key), materials=uids, cast_shadow=component["shadow"] and not transparent,
                        receive_shadow=True)
        for i, transform in enumerate(component["transforms"]):
            pos, rot, scale = to_falx(transform)
            if min(map(abs, scale)) <= 0.0001:
                report["degenerate"].append(component["actor"])
                continue
            name = component["label"]
            if len(component["transforms"]) > 1:
                name += f" [{i+1}]"
            visible = component["visible"] and not component["hidden"]
            entity = scene.add(name, pos, rot, scale, parent=scene.group(classify(mesh_name)),
                               visible=visible, mesh_renderer=renderer)
            report["instances"][entity] = [component["actor"], component["component"], i]


def light_rotation(light):
    # A UE light shines down local +X, a Falx light down local -Z.
    a, b, c, w = light["q"]
    forward = [1-2*(b*b+c*c), 2*(a*c-w*b), 2*(a*b+w*c)]
    return [math.asin(max(-1, min(1, forward[1]))),
            math.atan2(-forward[0], -forward[2]), 0.]


def approximate_probe():
    """Simple radiance approximation for glossy surfaces, not a UE capture.

    Two bright window openings on -X, a warm hearth on +Z, a broad ceiling
    bounce. Falx convolves this linear RGBE map for diffuse and specular IBL.
    """
    width, height = 128, 64
    pixels = bytearray(f"#?RADIANCE\nFORMAT=32-bit_rle_rgbe\n\n-Y {height} +X {width}\n", "ascii")
    for row in range(height):
        theta = (row+.5) * math.pi/height
        y = math.cos(theta)
        for col in range(width):
            phi = ((col+.5)/width - .5) * math.tau
            x, z = math.sin(theta)*math.cos(phi), math.sin(theta)*math.sin(phi)
            window = 1.5 if x < 0 and .075 < abs(z/x) < .50 and -.12 < y < .48 else 0.
            hearth = 2.5 * max(0., .98*z - .2*y)**48
            room = .35 + .14*y
            rgb = [room+window+hearth, .81*room+window+.42*hearth,
                   .65*room+1.12*window+.1*hearth]
            exponent = math.frexp(max(rgb))[1]
            pixels.extend(int(math.ldexp(v, 8-exponent)) for v in rgb)
            pixels.append(exponent+128)
    return pixels


def limit_probe_highlights(source):
    """Reduce blown-out window reflections in the unoccluded global probe."""
    import numpy as np

    # This UE cube exports as a flat RGBE panorama. Leave other encodings
    # (including scanline RLE) intact for the engine's regular HDR decoder.
    header = b"#?RADIANCE\nFORMAT=32-bit_rle_rgbe\n\n-Y 256 +X 512\n"
    if not source.startswith(header) or len(source) != len(header) + 256*512*4:
        return source
    pixels = np.frombuffer(source, np.uint8, offset=len(header)).reshape(-1, 4)
    rgb = pixels[:, :3] * np.exp2(pixels[:, 3:4].astype(float) - 136)
    peak = rgb.max(axis=1, keepdims=True)
    rgb /= 1 + peak / 2.5
    _, exp = np.frexp(rgb.max(axis=1, keepdims=True))
    mapped = np.column_stack([np.ldexp(rgb, 8-exp), exp+128]).astype(np.uint8)
    mapped[peak[:, 0] == 0] = 0
    return header + mapped.tobytes()


def room_probe(assets):
    folder = assets / "env"
    folder.mkdir(exist_ok=True)
    source = RAW / "lythwood_room_256.hdr"
    if source.is_file() and source.stat().st_size > 64:
        (folder/"room.hdr").write_bytes(limit_probe_highlights(source.read_bytes()))
    else:
        (folder/"room.hdr").write_bytes(approximate_probe())
    meta = fields(dict(uid=uid("room"), importer_version=1, kind="hdri"))
    meta += "\n[hdri]\n" + fields(dict(skybox_size=64, irradiance_size=16,
                                      prefilter_size=32, brdf_lut_size=32))
    (folder/"room.hdr.meta").write_text(meta, encoding="utf8")


def lighting(scene, data):
    scene.add("Room bounce", environment=dict(ibl=uid("room"), ambient_color=[.94, .96, 1.],
              ambient_intensity=.34, skybox_intensity=1., ibl_intensity=.36))
    lights = [l for l in data["lights"] if l["visible"] and not l["hidden"]
              and not l["label"].startswith("Mobile_")]
    for light in lights:
        if light["kind"] == "DirectionalLightComponent":
            scene.add("Sunlight", meters(light["p"]), light_rotation(light),
                      light=dict(kind="directional", intensity=10.,
                      color=[1., .95, .84], cast_shadow=True, shadow_bias=.00065))
    # Multiple platform variants share the same fixtures. Keep the strongest
    # distinct emitters and approximate the window area lights with wide spots.
    seen = set()
    for light in sorted(lights, key=lambda l: -(l["intensity"] or 0)):
        kind = light["kind"]
        if kind not in ("RectLightComponent", "PointLightComponent", "SpotLightComponent"):
            continue
        pos = meters(light["p"])
        key = kind, tuple(round(v, 1) for v in pos)
        if key in seen or len(seen) >= 8:
            continue
        seen.add(key)
        rect = kind == "RectLightComponent"
        color = [(v/255.)**2.2 for v in light["color"]]
        if rect:
            color = [1., .87, .72]
        intensity = (light["intensity"] or 0.) * (.042 if rect else .028)
        if light["label"].startswith("PointLight") and intensity < 1.:
            intensity = 1.6
        scene.add(light["label"], pos, light_rotation(light), parent=scene.group("Local lights"),
                  light=dict(kind="point" if kind == "PointLightComponent" else "spot",
                             color=color, intensity=intensity, range=max(2., light["radius"]/100),
                             inner_cone=math.radians(light["inner"] or 25),
                             outer_cone=math.radians(light["outer"] or 75),
                             cast_shadow=False, shadow_bias=.001))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--camera", choices=VIEWS, default="angle")
    parser.add_argument("--post-process", action="store_true",
                        help="use the office post profile and real-time GTAO instead of baked contacts")
    parser.add_argument("--scene-only", action="store_true", help="reuse converted materials")
    args = parser.parse_args()
    if args.post_process and args.scene_only:
        parser.error("--post-process requires remapping original AO channels. Omit --scene-only.")
    data = json.loads((RAW/"scene.json").read_text(encoding="utf8"))
    if not data["meshes"] or not data["lights"]:
        raise ValueError(f"Incomplete UE export. Check {RAW}/scene.json")
    orders, used = model_slots(data)
    assets = PROJECT / "assets"
    for path in (assets/"scenes", PROJECT/"settings", PROJECT/"scripts"):
        path.mkdir(exist_ok=True, parents=True)
    cache = RAW/"material-uids.json"
    if args.scene_only:
        materials = json.loads(cache.read_text(encoding="utf8"))
    else:
        from ue_scene_materials import convert_materials
        materials = convert_materials(RAW, assets, used)
        cache.write_text(json.dumps(materials, indent=2), encoding="utf8")
    models(data, assets, materials, orders)
    room_probe(assets)
    if not args.post_process:
        from ue_office_occlusion import bake
        bake(RAW, assets, data, materials, to_falx, uid)
    scene = Scene()
    cameras = {name: camera(*view) for name, view in VIEWS.items()}
    cam = cameras[args.camera]
    scene.add(args.camera, cam["eye"], camera=cam)
    lighting(scene, data)
    report = dict(instances={}, degenerate=[], effects=data["effects"], lights=data["lights"])
    place(scene, data, orders, materials, report)
    scene_id = uid(data["source"])
    header = scene_header(PROJECT, scene_id, "College Office")
    (assets/"scenes/main.scene.toml").write_text("\n".join([header] + scene.rows), encoding="utf8")
    (PROJECT/"project.toml").write_text(fields(dict(name="College Office",
        engine_version="0.2", entry_scene=scene_id)), encoding="utf8")
    settings = fields(dict(shadow_map_size=2048, max_lights=8, default_exposure=1.0))
    (PROJECT/"settings/render.toml").write_text(
        settings + (OFFICE_POST if args.post_process else ""), encoding="utf8")
    (PROJECT/"cameras.json").write_text(json.dumps(cameras, indent=2), encoding="utf8")
    (RAW/"import-report.json").write_text(json.dumps(report, indent=2), encoding="utf8")
    print(f"{len(orders)} meshes, {len(materials)} materials, {len(report['instances'])} placements, "
          f"{len(report['degenerate'])} degenerate. Main camera: {args.camera}")


if __name__ == "__main__":
    main()

"""Read the CollegeOffice level in UE's Python commandlet. Never save packages.

Run with -run=pythonscript -script=<this file> -nop4 -unattended -nosplash.
Intermediate files stay in build/office-raw, outside the game and Git.
"""
import hashlib
import json
import os
from pathlib import Path
import runpy
import traceback

import unreal as ue

HERE = Path(__file__).resolve().parent
OUT = HERE.parents[1] / "build" / "office-raw"
LEVEL = "/Game/Arts/Maps/CollegeOffice/LV_CollegeOffice_"
helpers = runpy.run_path(str(HERE / "ue-export-tiengen.py"))


def prop(obj, name, default=None):
    try:
        return obj.get_editor_property(name)
    except Exception:
        return default


def xyz(v):
    return [v.x, v.y, v.z]


def pose(t):
    q = t.rotation
    return dict(p=xyz(t.translation), q=[q.x, q.y, q.z, q.w], s=xyz(t.scale3d))


def world_transform(c):
    if hasattr(c, "get_world_transform"):
        return c.get_world_transform()
    return ue.Transform(c.get_world_location(), c.get_world_rotation(), c.get_world_scale())


def filename(obj, ext):
    key = hashlib.sha1(obj.get_path_name().encode()).hexdigest()[:10]
    return f"{key}_{obj.get_name()}.{ext}"


def export_room_probe():
    task = ue.AssetExportTask()
    task.object = ue.load_asset(LEVEL.rsplit("/", 1)[0] + "/HDRI/lythwood_room_256")
    task.filename = (OUT / "lythwood_room_256.hdr").as_posix()
    task.automated = True
    task.replace_identical = True
    task.prompt = False
    if not task.object or not ue.Exporter.run_asset_export_task(task):
        ue.log_warning("[Office] No HDRI. The importer will approximate room lighting.")


def main():
    OUT.mkdir(exist_ok=True, parents=True)
    data = dict(source=LEVEL + "P", components=[], lights=[], meshes={}, materials={},
                errors=[], effects=[], levels=[])
    meshes, materials, textures = {}, {}, {}

    def problem(key):
        msg = f"{key}: {traceback.format_exc()}"
        ue.log_warning(msg)
        data["errors"].append(msg)

    def save():
        tmp = OUT / "scene.tmp"
        tmp.write_text(json.dumps(data, ensure_ascii=False, indent=1, allow_nan=False), encoding="utf8")
        os.replace(tmp, OUT / "scene.json")
        ue.log("[Office] " + str({k: len(v) for k, v in data.items()}))

    def register(mat):
        if not mat:
            return None
        key = mat.get_path_name()
        materials[key] = mat
        return key

    def collect(actor):
        label = actor.get_actor_label()
        common = dict(label=label, actor=actor.get_path_name(),
                      hidden=bool(prop(actor, "hidden", False)))
        for c in actor.get_components_by_class(ue.StaticMeshComponent):
            mesh = prop(c, "static_mesh")
            if not mesh:
                continue
            ref = mesh.get_path_name()
            meshes[ref] = mesh
            if isinstance(c, ue.InstancedStaticMeshComponent):
                poses = [pose(c.get_instance_transform(i, world_space=True))
                         for i in range(c.get_instance_count())]
            else:
                poses = [pose(world_transform(c))]
            data["components"].append(dict(**common, component=c.get_name(), mesh=ref,
                visible=prop(c, "visible", True) and not prop(c, "hidden_in_game", False),
                shadow=prop(c, "cast_shadow", True), transforms=poses,
                materials=[register(m) for m in c.get_materials()]))
        for c in actor.get_components_by_class(ue.LightComponentBase):
            color = prop(c, "light_color")
            data["lights"].append(dict(**common, kind=c.get_class().get_name(),
                **pose(world_transform(c)), visible=prop(c, "visible", True),
                color=[color.r, color.g, color.b] if color else [255]*3,
                intensity=prop(c, "intensity"), units=str(prop(c, "intensity_units")),
                radius=prop(c, "attenuation_radius"), inner=prop(c, "inner_cone_angle"),
                outer=prop(c, "outer_cone_angle"), shadow=prop(c, "cast_shadows"),
                temperature=prop(c, "temperature") if prop(c, "use_temperature") else None,
                width=prop(c, "source_width"), height=prop(c, "source_height")))
        if any(tag in actor.get_class().get_name() for tag in
               ("Niagara", "Fog", "ReflectionCapture", "PostProcess")):
            data["effects"].append(dict(**common, kind=actor.get_class().get_name(),
                                        **pose(actor.get_actor_transform())))

    levels = ue.get_editor_subsystem(ue.LevelEditorSubsystem)
    actors = ue.get_editor_subsystem(ue.EditorActorSubsystem)
    for suffix in ("P", "LA", "LightLumen"):
        if (suffix == "LA" and data["components"]) or (suffix == "LightLumen" and data["lights"]):
            continue
        ue.log("[Office] Loading " + suffix)
        if not levels.load_level(LEVEL + suffix) and not ue.EditorLoadingAndSavingUtils.load_map(LEVEL + suffix):
            ue.log_warning("Could not load " + suffix)
            continue
        data["levels"].append(suffix)
        for actor in actors.get_all_level_actors():
            try:
                collect(actor)
            except Exception:
                problem(actor.get_path_name())
        save()

    if not data["components"]:
        raise RuntimeError("No mesh components in loaded level")

    for key in list(meshes):
        mesh = ue.load_asset(key)
        data["meshes"][key] = dict(file="models/" + filename(mesh, "glb"),
            slots=[register(slot.material_interface) for slot in prop(mesh, "static_materials", [])])
    for key in materials:
        try:
            mat = ue.load_asset(key) or materials[key]
            params, scalars, vectors = helpers["inspect_material_interface"](mat)
            parent = prop(mat, "parent")
            base = mat.get_base_material() if hasattr(mat, "get_base_material") else parent or mat
            info = dict(name=mat.get_name(), parent=parent.get_path_name() if parent else "",
                        blend=str(prop(base, "blend_mode")), two_sided=prop(base, "two_sided", False),
                        textures={}, scalars=scalars, vectors=vectors)
            data["materials"][key] = info
            for name, tex in params.items():
                if not isinstance(tex, ue.Texture2D):
                    continue
                rel = "textures/" + filename(tex, "png")
                textures[rel] = tex
                info["textures"][name] = rel
        except Exception:
            problem(key)
    save()
    opts = helpers["build_gltf_options"]()
    opts.bake_material_inputs = ue.GLTFMaterialBakeMode.DISABLED
    if hasattr(opts, "use_mesh_quantization"):
        opts.use_mesh_quantization = False
    if hasattr(ue.GLTFTextureImageFormat, "NONE"):
        opts.texture_image_format = ue.GLTFTextureImageFormat.NONE
    for key, info in data["meshes"].items():
        try:
            path = OUT / info["file"]
            ok, status = helpers["export_static_mesh"](ue.load_asset(key), key, str(path), opts)
            if not ok:
                raise RuntimeError(status)
        except Exception:
            problem(key)
    save()
    for rel, tex in textures.items():
        try:
            path = OUT / rel
            ok, status = helpers["export_texture_obj"](tex, rel, str(path))
            if not ok:
                raise RuntimeError(status)
            if "as .tga" in status:
                for mat in data["materials"].values():
                    for param, value in mat["textures"].items():
                        if value == rel:
                            mat["textures"][param] = rel[:-4] + ".tga"
        except Exception:
            problem(rel)
    save()
    export_room_probe()


if __name__ == "__main__":
    main()

r"""
Headless Unreal Engine 5 Python exporter for FalxEngine Tiengen demo assets.

Usage (read-only against the UE project; never checks out or saves any UE asset):
    set FALX_EXPORT_OUT=E:\_Code\FalxEngine-KS\examples\tiengen-demo\assets
    D:\UE\kgcode-release-c7\Engine\Binaries\Win64\UnrealEditor-Cmd.exe ^
        E:\C7\MainlineNoEngine\Client\C7.uproject ^
        -run=pythonscript -script=E:\_Code\FalxEngine-KS\engine\tools\ue-export-tiengen.py ^
        -nop4 -nosourcecontrol -unattended -nosplash
"""

import argparse
import json
import os
import re
import sys
import traceback
import unreal

MESH_MANIFEST = [
    # Tiengen Lake03 landmarks & props
    ("models/lake/jitai_01.glb", "/Game/Arts/Environment/Mesh/Tiengen_Lake03/Mesh/Props/SM_Tiengen_Lake03_JiTai_01"),
    ("models/lake/statue_01.glb", "/Game/Arts/Environment/Mesh/Tiengen_Lake03/Mesh/Props/SM_Tiengen_Lake03_statue01"),
    ("models/lake/statue_02.glb", "/Game/Arts/Environment/Mesh/Tiengen_Lake03/Mesh/Props/SM_Tiengen_Lake03_statue02"),
    ("models/lake/lake_light_01.glb", "/Game/Arts/Environment/Mesh/Tiengen_Lake03/Mesh/Props/SM_Tiengen_Lake03_Light01"),
    ("models/lake/decoration_01.glb", "/Game/Arts/Environment/Mesh/Tiengen_Lake03/Mesh/Props/SM_Tiengen_Lake03_Decoration01"),
    ("models/lake/decoration_02.glb", "/Game/Arts/Environment/Mesh/Tiengen_Lake03/Mesh/Props/SM_Tiengen_Lake03_Decoration02"),
    ("models/lake/decoration_08.glb", "/Game/Arts/Environment/Mesh/Tiengen_Lake03/Mesh/Props/SM_Tiengen_Lake03_Decoration08"),
    ("models/lake/engrave_tree_01.glb", "/Game/Arts/Environment/Mesh/Tiengen_Lake03/Mesh/SM_EngraveTree001"),
    ("models/lake/statue_03.glb", "/Game/Arts/Environment/Mesh/Tiengen_Lake03/Mesh/Props/SM_Tiengen_Lake03_statue03"),
    # Tiengen urban building modules
    ("models/building/shop_door_a.glb", "/Game/Arts/Environment/Mesh/Tiengen_HZ/Building/Storefront/SM_Backlund_Queen_Shop005_Door_A"),
    ("models/building/shop_pillar_c.glb", "/Game/Arts/Environment/Mesh/Tiengen_HZ/Building/Storefront/SM_Backlund_Queen_Shop005_Pillar_C"),
    ("models/building/shop_corner_a.glb", "/Game/Arts/Environment/Mesh/Tiengen_HZ/Building/Storefront/SM_Backlund_Queen_Shop006_Corner_A"),
    ("models/building/stone_stairs_01.glb", "/Game/Arts/Environment/Mesh/Tiengen_HZ/Building/Step/SM_Stairs001"),
    ("models/building/street_foundation_01.glb", "/Game/Arts/Environment/Mesh/Tiengen/Street/SM_Tiengen_Foundation_001"),
]

EXTRA_TEXTURE_MANIFEST = [
    ("textures/plaza_stone_albedo.png", "/Game/Arts/Environment/Mesh/Tiengen_HZ/Building/Floor/Texture/T_StoneGround015_03_DA"),
    ("textures/plaza_stone_normal.png", "/Game/Arts/Environment/Mesh/Tiengen_HZ/Building/Floor/Texture/T_StoneGround015_03_N"),
    ("textures/plaza_stone_mask.png", "/Game/Arts/Environment/Mesh/Tiengen_HZ/Building/Floor/Texture/T_StoneGround015_03_M"),
    ("textures/grass_albedo.png", "/Game/Arts/Environment/Mesh/Tiengen_Lake03/Texture/SM_FlowersSea_Grass03a_D"),
]

HDRI_MANIFEST = [
    ("env/tiengen_lake.hdr", "/Game/Arts/Environment/HDRI/T_Capture_Tiengen_Lake"),
    ("env/tiengen_daylight.hdr", "/Game/Arts/Environment/HDRI/T_autumn_field_puresky_2k"),
]


def _safe_slug(name):
    slug = re.sub(r"[^a-zA-Z0-9]+", "_", str(name)).strip("_").lower()
    return slug or "unnamed"


def _resolve_bake_size(max_tex_size):
    mapping = {
        64: "POT_64",
        128: "POT_128",
        256: "POT_256",
        512: "POT_512",
        1024: "POT_1024",
        2048: "POT_2048",
    }
    chosen = "POT_512"
    for limit in sorted(mapping):
        if max_tex_size <= limit:
            chosen = mapping[limit]
            break
    return getattr(unreal.GLTFMaterialBakeSizePOT, chosen, unreal.GLTFMaterialBakeSizePOT.POT_512)


def build_gltf_options(max_tex_size=512):
    opts = unreal.GLTFExportOptions()
    # Export geometry in meters (UE default GLTFExporter export_uniform_scale = 0.01)
    if hasattr(opts, "export_uniform_scale"):
        opts.export_uniform_scale = 0.01
    if hasattr(opts, "export_preview_mesh"):
        opts.export_preview_mesh = True
    if hasattr(opts, "export_vertex_colors"):
        opts.export_vertex_colors = False
    if hasattr(opts, "export_vertex_skin_weights"):
        opts.export_vertex_skin_weights = False
    if hasattr(opts, "texture_image_format"):
        try:
            opts.texture_image_format = unreal.GLTFTextureImageFormat.PNG
        except Exception:
            pass
    if hasattr(opts, "bake_material_inputs"):
        try:
            opts.bake_material_inputs = unreal.GLTFMaterialBakeMode.SIMPLE
        except Exception:
            pass
    if hasattr(opts, "default_material_bake_size"):
        try:
            opts.default_material_bake_size = _resolve_bake_size(max_tex_size)
        except Exception:
            pass
    if hasattr(opts, "export_material_variants"):
        try:
            opts.export_material_variants = unreal.GLTFVariantSetsMode.NONE
        except Exception:
            pass
    return opts


def load_uasset(asset_path):
    obj = unreal.load_asset(asset_path)
    if obj:
        return obj
    return unreal.EditorAssetLibrary.load_asset(asset_path)


def export_static_mesh(asset, asset_path, out_file, options):
    os.makedirs(os.path.dirname(out_file), exist_ok=True)
    try:
        res = unreal.GLTFExporter.export_to_gltf(asset, out_file, options, set())
        ok = res[0] if isinstance(res, tuple) else bool(res)
        if ok and os.path.isfile(out_file) and os.path.getsize(out_file) > 128:
            return True, f"{os.path.getsize(out_file)} bytes"
    except Exception as exc:
        unreal.log_warning(f"[FalxExport] GLTFExporter.export_to_gltf failed for {asset_path}: {exc}")

    task = unreal.AssetExportTask()
    task.object = asset
    task.filename = out_file
    task.automated = True
    task.replace_identical = True
    task.prompt = False
    task.options = options
    ok = unreal.Exporter.run_asset_export_task(task)
    if ok and os.path.isfile(out_file) and os.path.getsize(out_file) > 128:
        return True, f"{os.path.getsize(out_file)} bytes (AssetExportTask)"
    return False, f"export failed for {asset_path}"


def export_texture_obj(asset, asset_label, out_file):
    if not asset:
        return False, f"asset not found: {asset_label}"
    os.makedirs(os.path.dirname(out_file), exist_ok=True)
    task = unreal.AssetExportTask()
    task.object = asset
    task.filename = out_file
    task.automated = True
    task.replace_identical = True
    task.prompt = False
    ok = unreal.Exporter.run_asset_export_task(task)
    if ok and os.path.isfile(out_file) and os.path.getsize(out_file) > 64:
        return True, f"{os.path.getsize(out_file)} bytes"
    if out_file.lower().endswith(".png"):
        tga_file = out_file[:-4] + ".tga"
        task.filename = tga_file
        ok2 = unreal.Exporter.run_asset_export_task(task)
        if ok2 and os.path.isfile(tga_file) and os.path.getsize(tga_file) > 64:
            return True, f"{os.path.getsize(tga_file)} bytes (exported as .tga)"
    return False, f"texture export failed for {asset_label}"


def export_texture_or_hdri(asset_path, out_file):
    asset = load_uasset(asset_path)
    return export_texture_obj(asset, asset_path, out_file)


def classify_texture_role(param_name, tex_name):
    p = param_name.lower()
    t = tex_name.lower()
    if any(k in p for k in ("emissive", "glow")):
        return "emissive"
    if any(k in p for k in ("normal", "bump")) or t.endswith("_n") or t.endswith("_nr") or t.endswith("_nrh"):
        return "normal"
    if any(k in p for k in ("mask", "orm", "arm", "rough", "metal", "mra", "mrao")) or t.endswith("_m"):
        return "mask"
    if any(k in p for k in ("base", "albedo", "diffuse", "color", "tex_d")) or t.endswith("_d") or t.endswith("_da"):
        return "base_color"
    return "other"


def inspect_material_interface(mat):
    """Collect texture/scalar/vector parameters along a MaterialInstance parent chain."""
    chain = []
    cur = mat
    seen = set()
    while cur is not None:
        key = cur.get_path_name()
        if key in seen:
            break
        seen.add(key)
        chain.append(cur)
        try:
            cur = cur.get_editor_property("parent")
        except Exception:
            cur = None

    textures = {}
    scalars = {}
    vectors = {}
    # Walk from parent -> child so child overrides win
    for node in reversed(chain):
        try:
            for tp in node.get_editor_property("texture_parameter_values"):
                pname = str(tp.parameter_info.name)
                tval = tp.parameter_value
                if tval is not None:
                    textures[pname] = tval
        except Exception:
            pass
        try:
            for sp in node.get_editor_property("scalar_parameter_values"):
                pname = str(sp.parameter_info.name)
                scalars[pname] = float(sp.parameter_value)
        except Exception:
            pass
        try:
            for vp in node.get_editor_property("vector_parameter_values"):
                pname = str(vp.parameter_info.name)
                c = vp.parameter_value
                vectors[pname] = [round(float(c.r), 4), round(float(c.g), 4), round(float(c.b), 4), round(float(c.a), 4)]
        except Exception:
            pass
    return textures, scalars, vectors


def parse_args():
    parser = argparse.ArgumentParser(add_help=False)
    parser.add_argument("--output", dest="output", default=None)
    parser.add_argument("--max-tex-size", dest="max_tex_size", type=int, default=512)
    parser.add_argument("--skip-meshes", dest="skip_meshes", action="store_true", default=False)
    args, _ = parser.parse_known_args(sys.argv[1:])
    return args


def main():
    args = parse_args()
    out_root = args.output or os.environ.get("FALX_EXPORT_OUT")
    if not out_root:
        out_root = os.path.abspath(
            os.path.join(os.path.dirname(__file__), "..", "..", "examples", "tiengen-demo", "assets")
        )
    skip_meshes = args.skip_meshes or os.environ.get("FALX_SKIP_MESHES") == "1"
    os.makedirs(out_root, exist_ok=True)
    unreal.log(f"[FalxExport] Output root: {out_root} (max_tex_size={args.max_tex_size}, skip_meshes={skip_meshes})")

    options = build_gltf_options(args.max_tex_size)
    report = {
        "out_root": out_root,
        "meshes": [],
        "mesh_materials": {},
        "materials": {},
        "textures": [],
        "hdri": [],
        "errors": [],
    }
    exported_tex_paths = {}  # ue_path -> rel_png_path

    def ensure_exported_texture(tex_obj):
        tpath = tex_obj.get_path_name()
        if tpath in exported_tex_paths:
            return exported_tex_paths[tpath]
        tname = tex_obj.get_name()
        rel = f"textures/ue/{_safe_slug(tname)}.png"
        dest = os.path.join(out_root, rel.replace("/", os.sep))
        ok, info = export_texture_obj(tex_obj, tpath, dest)
        if ok:
            unreal.log(f"[FalxExport] MAT-TEX OK {rel} <- {tname} ({info})")
            actual_rel = rel[:-4] + ".tga" if "(exported as .tga)" in info else rel
            exported_tex_paths[tpath] = actual_rel
            report["textures"].append({"path": actual_rel, "source": tpath, "name": tname, "info": info})
            return actual_rel
        unreal.log_warning(f"[FalxExport] MAT-TEX SKIP {tpath}: {info}")
        report["errors"].append({"path": rel, "source": tpath, "error": info})
        exported_tex_paths[tpath] = None
        return None

    for rel, uasset in MESH_MANIFEST:
        asset = load_uasset(uasset)
        if not asset:
            unreal.log_warning(f"[FalxExport] MESH SKIP {rel}: asset not found: {uasset}")
            report["errors"].append({"path": rel, "error": f"asset not found: {uasset}"})
            continue

        if not skip_meshes:
            dest = os.path.join(out_root, rel.replace("/", os.sep))
            try:
                ok, info = export_static_mesh(asset, uasset, dest, options)
                if ok:
                    unreal.log(f"[FalxExport] MESH OK  {rel} ({info})")
                    report["meshes"].append({"path": rel, "source": uasset, "info": info})
                else:
                    unreal.log_warning(f"[FalxExport] MESH SKIP {rel}: {info}")
                    report["errors"].append({"path": rel, "error": info})
            except Exception as exc:
                unreal.log_error(f"[FalxExport] MESH ERR {rel}: {exc}\n{traceback.format_exc()}")
                report["errors"].append({"path": rel, "error": str(exc)})

        # Inspect material slots & export referenced textures
        slot_names = []
        try:
            for slot in asset.get_editor_property("static_materials"):
                mat = slot.material_interface
                if not mat:
                    slot_names.append(None)
                    continue
                mname = mat.get_name()
                slot_names.append(mname)
                if mname not in report["materials"]:
                    tex_params, scalars, vectors = inspect_material_interface(mat)
                    mat_entry = {
                        "ue_path": mat.get_path_name(),
                        "textures": {},
                        "roles": {},
                        "scalars": scalars,
                        "vectors": vectors,
                    }
                    for pname, tobj in tex_params.items():
                        tname = tobj.get_name()
                        role = classify_texture_role(pname, tname)
                        # Export albedo/normal/mask/emissive textures (skip huge lookup/noise helpers if unrelated)
                        rel_tex = ensure_exported_texture(tobj)
                        mat_entry["textures"][pname] = {"name": tname, "role": role, "file": rel_tex}
                        if rel_tex and role in ("base_color", "normal", "mask", "emissive") and role not in mat_entry["roles"]:
                            mat_entry["roles"][role] = rel_tex
                    report["materials"][mname] = mat_entry
        except Exception as exc:
            unreal.log_warning(f"[FalxExport] Material inspection failed for {rel}: {exc}")
        report["mesh_materials"][rel] = slot_names

    for rel, uasset in EXTRA_TEXTURE_MANIFEST:
        dest = os.path.join(out_root, rel.replace("/", os.sep))
        try:
            ok, info = export_texture_or_hdri(uasset, dest)
            if ok:
                unreal.log(f"[FalxExport] TEX  OK  {rel} ({info})")
                report["textures"].append({"path": rel, "source": uasset, "info": info})
            else:
                unreal.log_warning(f"[FalxExport] TEX  SKIP {rel}: {info}")
                report["errors"].append({"path": rel, "error": info})
        except Exception as exc:
            unreal.log_error(f"[FalxExport] TEX  ERR {rel}: {exc}")
            report["errors"].append({"path": rel, "error": str(exc)})

    for rel, uasset in HDRI_MANIFEST:
        dest = os.path.join(out_root, rel.replace("/", os.sep))
        try:
            ok, info = export_texture_or_hdri(uasset, dest)
            if ok:
                unreal.log(f"[FalxExport] HDRI OK  {rel} ({info})")
                report["hdri"].append({"path": rel, "source": uasset, "info": info})
            else:
                unreal.log_warning(f"[FalxExport] HDRI SKIP {rel}: {info}")
                report["errors"].append({"path": rel, "error": info})
        except Exception as exc:
            unreal.log_error(f"[FalxExport] HDRI ERR {rel}: {exc}")
            report["errors"].append({"path": rel, "error": str(exc)})

    report_path = os.path.join(os.path.dirname(out_root), "export-report.json")
    with open(report_path, "w", encoding="utf-8") as f:
        json.dump(report, f, indent=2, ensure_ascii=False)
    unreal.log(
        f"[FalxExport] Done: meshes={len(report['meshes'])}, materials={len(report['materials'])}, "
        f"textures={len(report['textures'])}, hdri={len(report['hdri'])}, errors={len(report['errors'])}"
    )


if __name__ == "__main__":
    main()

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

TEXTURE_MANIFEST = [
    ("textures/lake_light_albedo.png", "/Game/Arts/Environment/Mesh/Tiengen_Lake03/Texture/MI_Tiengen_Lake03_Light02_D"),
    ("textures/lake_light_normal.png", "/Game/Arts/Environment/Mesh/Tiengen_Lake03/Texture/MI_Tiengen_Lake03_Light02_N"),
    ("textures/lake_light_mr.png", "/Game/Arts/Environment/Mesh/Tiengen_Lake03/Texture/MI_Tiengen_Lake03_Light02_M"),
    ("textures/bigtree_leaf_albedo.png", "/Game/Arts/Environment/Mesh/Tiengen_Lake03/Texture/T_Tiengen_Lake03_Bigtree01Leaf_D"),
    ("textures/bigtree_leaf_normal.png", "/Game/Arts/Environment/Mesh/Tiengen_Lake03/Texture/T_Tiengen_Lake03_Bigtree01Leaf_N"),
    ("textures/grass_albedo.png", "/Game/Arts/Environment/Mesh/Tiengen_Lake03/Texture/SM_FlowersSea_Grass03a_D"),
]

HDRI_MANIFEST = [
    ("env/tiengen_lake.hdr", "/Game/Arts/Environment/HDRI/T_Capture_Tiengen_Lake"),
]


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


def export_static_mesh(asset_path, out_file, options):
    asset = load_uasset(asset_path)
    if not asset:
        return False, f"asset not found: {asset_path}"
    os.makedirs(os.path.dirname(out_file), exist_ok=True)
    # Try GLTFExporter API first
    try:
        res = unreal.GLTFExporter.export_to_gltf(asset, out_file, options, set())
        ok = res[0] if isinstance(res, tuple) else bool(res)
        if ok and os.path.isfile(out_file) and os.path.getsize(out_file) > 128:
            return True, f"{os.path.getsize(out_file)} bytes"
    except Exception as exc:
        unreal.log_warning(f"[FalxExport] GLTFExporter.export_to_gltf failed for {asset_path}: {exc}")

    # Fallback via AssetExportTask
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


def export_texture_or_hdri(asset_path, out_file):
    asset = load_uasset(asset_path)
    if not asset:
        return False, f"asset not found: {asset_path}"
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
    # Some UE Texture2D exporters only export TGA if PNG is not supported directly
    if out_file.lower().endswith(".png"):
        tga_file = out_file[:-4] + ".tga"
        task.filename = tga_file
        ok2 = unreal.Exporter.run_asset_export_task(task)
        if ok2 and os.path.isfile(tga_file) and os.path.getsize(tga_file) > 64:
            return True, f"{os.path.getsize(tga_file)} bytes (exported as .tga)"
    return False, f"texture export failed for {asset_path}"


def parse_args():
    parser = argparse.ArgumentParser(add_help=False)
    parser.add_argument("--output", dest="output", default=None)
    parser.add_argument("--max-tex-size", dest="max_tex_size", type=int, default=512)
    args, _ = parser.parse_known_args(sys.argv[1:])
    return args


def main():
    args = parse_args()
    out_root = args.output or os.environ.get("FALX_EXPORT_OUT")
    if not out_root:
        out_root = os.path.abspath(
            os.path.join(os.path.dirname(__file__), "..", "..", "examples", "tiengen-demo", "assets")
        )
    os.makedirs(out_root, exist_ok=True)
    unreal.log(f"[FalxExport] Output root: {out_root} (max_tex_size={args.max_tex_size})")

    options = build_gltf_options(args.max_tex_size)
    report = {"out_root": out_root, "meshes": [], "textures": [], "hdri": [], "errors": []}

    for rel, uasset in MESH_MANIFEST:
        dest = os.path.join(out_root, rel.replace("/", os.sep))
        try:
            ok, info = export_static_mesh(uasset, dest, options)
            if ok:
                unreal.log(f"[FalxExport] MESH OK  {rel} ({info})")
                report["meshes"].append({"path": rel, "source": uasset, "info": info})
            else:
                unreal.log_warning(f"[FalxExport] MESH SKIP {rel}: {info}")
                report["errors"].append({"path": rel, "error": info})
        except Exception as exc:
            msg = f"{exc}\n{traceback.format_exc()}"
            unreal.log_error(f"[FalxExport] MESH ERR {rel}: {msg}")
            report["errors"].append({"path": rel, "error": str(exc)})

    for rel, uasset in TEXTURE_MANIFEST:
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
        f"[FalxExport] Done: meshes={len(report['meshes'])}, textures={len(report['textures'])}, "
        f"hdri={len(report['hdri'])}, errors={len(report['errors'])}"
    )


if __name__ == "__main__":
    main()

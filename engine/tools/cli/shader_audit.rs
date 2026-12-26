//! Shader 2.0 variant & capability audit CLI (`falx shader-audit`).
//!
//! Compiles all shaders referenced by a project (using resolved 2.0 material `EffectiveCompileKey`s)
//! and reports per-shader/per-pass auto-inferred keyword scopes, variant counts, Default Shadow/Depth
//! fallback eligibility, custom WPO/AlphaClip/PDO passes, and Blake3 IR deduplication ratio.

use crate::{Result, export::Target, project_assets};
use falx_shader_build::v2::{ShaderAuditEntry, summarize_shader_audit};
use serde::Serialize;
use std::path::Path;

#[derive(Clone, Debug, Serialize)]
pub struct ProjectShaderAudit {
    pub project: String,
    pub platform: String,
    pub total_shaders: usize,
    pub total_variants: usize,
    pub total_raw_stages: usize,
    pub total_unique_blobs: usize,
    pub overall_dedup_ratio: f32,
    pub shaders: Vec<ShaderAuditEntryJson>,
}

#[derive(Clone, Debug, Serialize)]
pub struct PassAuditJson {
    pub pass: String,
    pub role: String,
    pub inferred_keywords: Vec<String>,
    pub variant_count: usize,
    pub fallback_default_variants: usize,
    pub custom_wpo_or_clip_variants: usize,
}

#[derive(Clone, Debug, Serialize)]
pub struct ShaderAuditEntryJson {
    pub uid: String,
    pub path: String,
    pub name: String,
    pub domain: String,
    pub shading_model: String,
    pub material_stride_bytes: u32,
    pub texture_count: usize,
    pub sampler_count: usize,
    pub total_variants: usize,
    pub raw_stages: usize,
    pub unique_blobs: usize,
    pub dedup_ratio: f32,
    pub passes: Vec<PassAuditJson>,
}

impl From<ShaderAuditEntry> for ShaderAuditEntryJson {
    fn from(s: ShaderAuditEntry) -> Self {
        Self {
            uid: s.uid.to_canonical(),
            path: s.path,
            name: s.name,
            domain: s.domain,
            shading_model: s.shading_model,
            material_stride_bytes: s.material_stride_bytes,
            texture_count: s.texture_count,
            sampler_count: s.sampler_count,
            total_variants: s.total_variants,
            raw_stages: s.raw_stages,
            unique_blobs: s.unique_blobs,
            dedup_ratio: s.dedup_ratio,
            passes: s
                .passes
                .into_iter()
                .map(|p| PassAuditJson {
                    pass: p.pass,
                    role: p.role,
                    inferred_keywords: p.inferred_keywords,
                    variant_count: p.variant_count,
                    fallback_default_variants: p.fallback_default_variants,
                    custom_wpo_or_clip_variants: p.custom_wpo_or_clip_variants,
                })
                .collect(),
        }
    }
}

pub fn audit_project_shaders(
    root: &Path,
    project_path: &Path,
    target: Target,
) -> Result<ProjectShaderAudit> {
    let loaded = project_assets::load_project_store(project_path)?;
    let (sources, requests) = project_assets::collect_project_shader_requests_v2(
        loaded.store.as_ref(),
        &loaded.registry,
        target,
        None,
    )?;

    let mut shader_audits = Vec::new();
    let mut total_variants = 0usize;
    let mut total_raw_stages = 0usize;
    let mut unique_hashes = std::collections::BTreeSet::new();

    let cooked = crate::shader_cook::cook(root, loaded.store.as_ref(), &sources, &requests, target.shader_target())
        .map_err(|e| format!("shader audit compile error: {e}"))?;
    for shader in cooked {
        let compiled = shader.into_single();
        for blob in &compiled.blobs {
            unique_hashes.insert(blob.hash);
        }
        let summary = summarize_shader_audit(&compiled);
        total_variants += summary.total_variants;
        total_raw_stages += summary.raw_stages;
        shader_audits.push(ShaderAuditEntryJson::from(summary));
    }

    let total_unique_blobs = unique_hashes.len();
    let overall_dedup_ratio = if total_raw_stages == 0 {
        0.0
    } else {
        1.0 - (total_unique_blobs as f32 / total_raw_stages as f32)
    };

    Ok(ProjectShaderAudit {
        project: loaded.manifest.name,
        platform: target.name().to_owned(),
        total_shaders: shader_audits.len(),
        total_variants,
        total_raw_stages,
        total_unique_blobs,
        overall_dedup_ratio,
        shaders: shader_audits,
    })
}

pub fn format_audit_report(audit: &ProjectShaderAudit, as_json: bool) -> Result<String> {
    if as_json {
        return Ok(serde_json::to_string_pretty(audit)?);
    }
    let mut out = String::new();
    out.push_str(&format!(
        "Falx Shader 2.0 Audit — Project: {} ({})\n",
        audit.project, audit.platform
    ));
    out.push_str(&format!(
        "Summary: {} shaders | {} variants | {} raw stages -> {} unique Blake3 blobs ({:.1}% dedup)\n\n",
        audit.total_shaders,
        audit.total_variants,
        audit.total_raw_stages,
        audit.total_unique_blobs,
        audit.overall_dedup_ratio * 100.0
    ));
    for sh in &audit.shaders {
        out.push_str(&format!(
            "Shader: {} ({}) [uid={}]\n  Domain={} | ShadingModel={} | MaterialStride={} B | Textures={} | Samplers={} | Variants={} | Blobs={}/{} ({:.1}% dedup)\n",
            sh.name,
            sh.path,
            sh.uid,
            sh.domain,
            sh.shading_model,
            sh.material_stride_bytes,
            sh.texture_count,
            sh.sampler_count,
            sh.total_variants,
            sh.unique_blobs,
            sh.raw_stages,
            sh.dedup_ratio * 100.0
        ));
        for p in &sh.passes {
            let kws = if p.inferred_keywords.is_empty() {
                "-".to_owned()
            } else {
                p.inferred_keywords.join(", ")
            };
            out.push_str(&format!(
                "    pass {:<16} role={:<24} variants={:<3} default_fallback={:<3} custom_wpo_clip={:<3} scope=[{}]\n",
                p.pass,
                p.role,
                p.variant_count,
                p.fallback_default_variants,
                p.custom_wpo_or_clip_variants,
                kws
            ));
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use falx_build::{
        material_v2::MaterialTomlV2,
        project::{ProjectManifest, SceneToml},
    };
    use falx_runtime::fileloader::{
        material_v2::{MaterialRenderStateOverrides, ParamValue},
        shader::VariantValue,
        uid::{AssetUid, builtin_uids},
    };
    use std::{
        collections::BTreeMap,
        fs,
        time::{SystemTime, UNIX_EPOCH},
    };

    #[test]
    fn shader_audit_reports_inferred_scopes_wpo_gating_and_dedup_for_v2_project() {
        let stamp = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let dir = std::env::temp_dir().join(format!("falx-audit-test-{}-{stamp}", std::process::id()));
        fs::create_dir_all(dir.join("assets/scenes")).unwrap();
        fs::create_dir_all(dir.join("assets/shaders")).unwrap();
        fs::create_dir_all(dir.join("assets/materials")).unwrap();

        let scene_uid = AssetUid::deterministic("audit", "/assets/scenes/main");
        let manifest = ProjectManifest {
            name: "AuditDemo".into(),
            engine_version: "0.2".into(),
            entry_scene: scene_uid,
            editor_startup_scene: None,
            default_environment: None,
            default_font: None,
        };
        fs::write(dir.join("project.toml"), manifest.to_toml_bytes().unwrap()).unwrap();
        let scene = SceneToml::new(scene_uid, "Main".into(), vec![]);
        fs::write(dir.join("assets/scenes/main.scene.toml"), scene.to_toml_bytes().unwrap()).unwrap();

        let shader_uid = AssetUid::deterministic("falx.shader", "/assets/shaders/wind_leaf");
        fs::write(
            dir.join("assets/shaders/wind_leaf.shader.toml"),
            format!("uid = \"{shader_uid}\"\nname = \"WindLeaf\"\nsource = \"wind_leaf.wesl\"\n"),
        )
        .unwrap();
        fs::write(
            dir.join("assets/shaders/wind_leaf.wesl"),
            r#"
import falx::surface::{VertexIn, VertexOutput, FragmentIn, SurfaceData, default_vertex_output, default_surface};

@shader(shading_model(foliage), blend(opaque), cull(none))
@material_params
struct MaterialParams {
    @default(vec4(0.3, 0.7, 0.2, 1.0))
    @color
    base_color: vec4<f32>,

    @default(0.12)
    wind_amp: f32,
};

@keyword
override USE_WIND: bool = false;

fn eval_vertex(in_v: VertexIn, mat: MaterialParams) -> VertexOutput {
    var out = default_vertex_output();
    if (USE_WIND) {
        out.world_offset = vec3<f32>(sin(in_v.time + in_v.world_pos.x) * mat.wind_amp, 0.0, 0.0);
    }
    return out;
}

fn eval_surface(in_f: FragmentIn, mat: MaterialParams) -> SurfaceData {
    var s = default_surface(in_f);
    s.base_color = mat.base_color.rgb;
    s.translucency = 0.4;
    return s;
}
"#,
        )
        .unwrap();

        // Master (USE_WIND=false) and Child (USE_WIND=true) materials
        let master_uid = AssetUid::deterministic("audit", "/assets/materials/leaf_master");
        let child_uid = AssetUid::deterministic("audit", "/assets/materials/leaf_wind");
        let master = MaterialTomlV2 {
            schema_version: 2,
            uid: master_uid,
            shader: Some(shader_uid),
            parent: None,
            lock_static_switches: false,
            render_state: MaterialRenderStateOverrides::default(),
            params: BTreeMap::from([("wind_amp".into(), ParamValue::F32(0.15))]),
            textures: BTreeMap::new(),
            samplers: BTreeMap::new(),
            keywords: BTreeMap::from([("USE_WIND".into(), VariantValue::Bool(false))]),
        };
        let child = MaterialTomlV2 {
            schema_version: 2,
            uid: child_uid,
            shader: None,
            parent: Some(master_uid),
            lock_static_switches: false,
            render_state: MaterialRenderStateOverrides::default(),
            params: BTreeMap::new(),
            textures: BTreeMap::new(),
            samplers: BTreeMap::new(),
            keywords: BTreeMap::from([("USE_WIND".into(), VariantValue::Bool(true))]),
        };
        fs::write(
            dir.join("assets/materials/leaf_master.material.toml"),
            master.to_toml_bytes().unwrap(),
        )
        .unwrap();
        fs::write(
            dir.join("assets/materials/leaf_wind.material.toml"),
            child.to_toml_bytes().unwrap(),
        )
        .unwrap();

        let root = crate::workspace_root();
        let audit = audit_project_shaders(&root, &dir, Target::Web).unwrap();
        assert_eq!(audit.project, "AuditDemo");
        let leaf = audit.shaders.iter().find(|s| s.name == "WindLeaf").unwrap();
        assert_eq!(leaf.shading_model, "foliage");
        let shadow_pass = leaf.passes.iter().find(|p| p.pass == "shadow").unwrap();
        assert!(shadow_pass.inferred_keywords.contains(&"USE_WIND".to_owned()));
        assert_eq!(shadow_pass.fallback_default_variants, 1);
        assert_eq!(shadow_pass.custom_wpo_or_clip_variants, 1);

        let text = format_audit_report(&audit, false).unwrap();
        assert!(text.contains("WindLeaf"));
        let json = format_audit_report(&audit, true).unwrap();
        assert!(json.contains("\"WindLeaf\""));

        // Also verify release FLXSHD02 strips ShaderUiSchema while editor preserves it!
        let loaded = project_assets::load_project_store(&dir).unwrap();
        let rel_lib = project_assets::project_shader_library_v2_from_store(
            &root,
            loaded.store.as_ref(),
            &loaded.registry,
            Target::Web,
            Some(loaded.settings.lighting_path),
        )
        .unwrap();
        assert!(rel_lib.ui_schemas.is_none());
        assert!(rel_lib.shader_by_uid(shader_uid).is_some());
        assert!(rel_lib.shader_by_uid(builtin_uids::lit_shader()).is_some());

        let ed_lib = project_assets::project_shader_library_v2_from_store(
            &root,
            loaded.store.as_ref(),
            &loaded.registry,
            Target::Web,
            None,
        )
        .unwrap();
        assert!(ed_lib.ui_schemas.is_some());

        let _ = fs::remove_dir_all(&dir);
    }
}

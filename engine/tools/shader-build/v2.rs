//! Shader 2.0 end-to-end compilation pipeline (`FLXSHD02` builder, Blake3 IR deduplication,
//! single-shader incremental compilation, and `shader-audit` report generator).

use crate::{
    Result, ShaderTarget,
    assets::native::{compile_dxil, dx12_options_v2, spirv_options_v2},
    frontend::{KeywordDecl, ParsedSurfaceShader, ShaderCompileDiagnostic, parse_surface_wesl},
    scope::{
        compile_specialized_stage, infer_entries_keyword_scope, infer_pass_keyword_scope,
        reflect_variant_capabilities,
    },
    stripper::ShaderHeaderV2,
    synthesize::{synthesize_post_passes, synthesize_surface_passes},
    translate,
};
use falx_runtime::fileloader::{
    shader::{Binding, BindingKind, Stage, VariantValue},
    shader_v2::{
        CompiledStageRef, CompiledVariant, ShaderCapabilities, ShaderDomain, ShaderEntry,
        ShaderLibraryV2, ShaderUiSchema, StageBlob, compute_variant_key_hash,
    },
    uid::AssetUid,
};
use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
};
use wesl::{
    resolver::VirtualResolver,
    syntax::{ModulePath, PathOrigin},
};

mod inputs;
pub use inputs::{ShaderModules, ShaderInput};
use inputs::TrackingResolver;

pub type ProjectSources = BTreeMap<String, Vec<u8>>;

#[derive(Clone, Debug)]
pub struct ShaderCompileRequestV2 {
    pub manifest_path: String,
    pub variant_sets: Vec<BTreeMap<String, VariantValue>>,
    pub platform: Option<String>,
    pub quality: Option<String>,
}

impl ShaderCompileRequestV2 {
    pub fn default_only(manifest_path: impl Into<String>) -> Self {
        Self {
            manifest_path: manifest_path.into(),
            variant_sets: vec![BTreeMap::new()],
            platform: None,
            quality: None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct SingleShaderBuildResult {
    pub entry: ShaderEntry,
    pub blobs: Vec<StageBlob>,
    pub ui_schema: ShaderUiSchema,
    pub raw_stage_count: usize,
    pub unique_blob_count: usize,
}

#[derive(Clone, Debug)]
pub struct PassAuditSummary {
    pub pass: String,
    pub role: String,
    pub inferred_keywords: Vec<String>,
    pub variant_count: usize,
    pub fallback_default_variants: usize,
    pub custom_wpo_or_clip_variants: usize,
}

#[derive(Clone, Debug)]
pub struct ShaderAuditEntry {
    pub uid: AssetUid,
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
    pub passes: Vec<PassAuditSummary>,
}

fn mount_dir_wesl(
    folder: &Path,
    origin: PathOrigin,
    resolver: &mut VirtualResolver<'_>,
) -> Result<()> {
    if !folder.try_exists()? {
        return Ok(());
    }
    let mut stack = vec![folder.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let path = entry.path();
            if entry.file_type()?.is_dir() {
                stack.push(path);
            } else if path.extension().is_some_and(|ext| ext == "wesl") {
                let rel = path
                    .strip_prefix(folder)?
                    .to_str()
                    .ok_or("non UTF-8 shader path")?
                    .replace('\\', "/");
                let text = fs::read_to_string(&path)?;
                let stem = rel.strip_suffix(".wesl").unwrap_or(&rel);
                if let Some(inc_stem) = stem.strip_prefix("include/") {
                    let inc_comps: Vec<String> = inc_stem.split('/').map(str::to_owned).collect();
                    resolver.add_module(
                        ModulePath::new(origin.clone(), inc_comps),
                        Cow::Owned(text.clone()),
                    );
                }
                let comps: Vec<String> = stem.split('/').map(str::to_owned).collect();
                resolver.add_module(ModulePath::new(origin.clone(), comps), Cow::Owned(text));
            }
        }
    }
    Ok(())
}

fn read_text(root: &Path, sources: &ProjectSources, path: &str) -> Result<String> {
    if let Some(bytes) = sources.get(path) {
        return String::from_utf8(bytes.clone()).map_err(|e| format!("{path}: {e}").into());
    }
    let rel = path.strip_prefix("engine/").unwrap_or(path);
    let direct = root.join(crate::ENGINE_SHADER_DIR).join(rel);
    if direct.is_file() {
        return fs::read_to_string(&direct)
            .map_err(|e| format!("{}: {e}", direct.display()).into());
    }
    for bucket in ["surface", "system", "internal", "include"] {
        let candidate = root.join(crate::ENGINE_SHADER_DIR).join(bucket).join(rel);
        if candidate.is_file() {
            return fs::read_to_string(&candidate)
                .map_err(|e| format!("{}: {e}", candidate.display()).into());
        }
    }
    Err(format!("missing shader file '{path}'").into())
}

fn resolve_rel(manifest_path: &str, rel: &str) -> String {
    if let Some(abs) = rel.strip_prefix('/') {
        return abs.to_owned();
    }
    match manifest_path.rsplit_once('/') {
        Some((dir, _)) => format!("{dir}/{rel}"),
        None => rel.to_owned(),
    }
}

fn merge_stage_bindings(vs: &[Binding], fs: Option<&[Binding]>) -> Vec<Binding> {
    let mut merged: BTreeMap<(u32, u32), Binding> = BTreeMap::new();
    for b in vs.iter().chain(fs.iter().flat_map(|f| f.iter())) {
        merged
            .entry((b.group, b.binding))
            .and_modify(|existing| {
                for &st in &b.stages {
                    if !existing.stages.contains(&st) {
                        existing.stages.push(st);
                    }
                }
            })
            .or_insert_with(|| b.clone());
    }
    merged.into_values().collect()
}

fn emit_stage_blob(
    root: &Path,
    path: &str,
    role: &str,
    all_bindings: &[Binding],
    stage: &crate::scope::SpecializedStageV2,
    target: ShaderTarget,
) -> Result<StageBlob> {
    match target {
        ShaderTarget::Web => Ok(StageBlob::from_wgsl(stage.wgsl.clone())),
        ShaderTarget::Vulkan => {
            let options = spirv_options_v2(role, all_bindings);
            let naga_stage = match stage.kind {
                Stage::Vertex => naga::ShaderStage::Vertex,
                Stage::Fragment => naga::ShaderStage::Fragment,
                Stage::Compute => naga::ShaderStage::Compute,
            };
            let pipeline = naga::back::spv::PipelineOptions {
                shader_stage: naga_stage,
                entry_point: stage.entry.clone(),
            };
            let words = naga::back::spv::write_vec(
                &stage.module,
                &stage.info,
                &options,
                Some(&pipeline),
            )
            .map_err(|e| format!("{path}: {} SPIR-V: {e}", stage.entry))?;
            Ok(StageBlob::from_spirv(words))
        }
        ShaderTarget::Dx12 => {
            let options = dx12_options_v2(role, all_bindings);
            let naga_stage = match stage.kind {
                Stage::Vertex => naga::ShaderStage::Vertex,
                Stage::Fragment => naga::ShaderStage::Fragment,
                Stage::Compute => naga::ShaderStage::Compute,
            };
            let (hlsl, entry_name) = translate(
                &stage.module,
                &stage.info,
                &options,
                naga_stage,
                &stage.entry,
            )?;
            let dxil = compile_dxil(root, path, &hlsl, &entry_name, stage.kind)?;
            Ok(StageBlob::from_dxil(dxil))
        }
    }
}

fn expand_non_surface_variants(
    scope_kws: &[String],
    decls: &[KeywordDecl],
) -> Vec<BTreeMap<String, VariantValue>> {
    let mut combos = vec![BTreeMap::new()];
    for name in scope_kws {
        let Some(decl) = decls.iter().find(|k| k.name == *name) else {
            continue;
        };
        let vals = if !decl.allowed_values.is_empty() {
            decl.allowed_values.clone()
        } else if decl.is_bool {
            vec![VariantValue::Bool(false), VariantValue::Bool(true)]
        } else {
            vec![decl.default_value.clone()]
        };
        let mut next = Vec::with_capacity(combos.len() * vals.len());
        for base in &combos {
            for v in &vals {
                let mut m = base.clone();
                m.insert(name.clone(), v.clone());
                next.push(m);
            }
        }
        combos = next;
    }
    combos
}

#[allow(clippy::too_many_arguments)]
fn compile_non_surface_shader_v2(
    root: &Path,
    mut resolver: TrackingResolver<'_>,
    req: &ShaderCompileRequestV2,
    header: &ShaderHeaderV2,
    uid: AssetUid,
    source_path: &str,
    parsed: &ParsedSurfaceShader,
    target: ShaderTarget,
    previous: Option<&ShaderLibraryV2>,
) -> std::result::Result<SingleShaderBuildResult, ShaderCompileDiagnostic> {
    if parsed.explicit_passes.is_empty() {
        return Err(ShaderCompileDiagnostic {
            file: source_path.to_owned(),
            line: 1,
            column: 1,
            message: format!(
                "non-surface shader '{}' (domain '{}') requires at least one @pass(role(...)) entry function",
                header.name,
                parsed.domain.as_str()
            ),
        });
    }

    let root_stem = source_path.strip_prefix("engine/").unwrap_or(source_path);
    let root_stem = root_stem.strip_suffix(".wesl").unwrap_or(root_stem);
    let root_comps: Vec<String> = root_stem.split('/').map(str::to_owned).collect();
    let root_mod = ModulePath::new(PathOrigin::Absolute, root_comps);
    resolver.add_module(root_mod.clone(), Cow::Owned(parsed.cleaned_wesl.clone()));

    let mut blobs: Vec<StageBlob> = Vec::new();
    let mut intern_blob = |blob: StageBlob| -> u32 {
        if let Some(pos) = blobs.iter().position(|b| b.hash == blob.hash) {
            return pos as u32;
        }
        let idx = blobs.len() as u32;
        blobs.push(blob);
        idx
    };

    let mut variants = Vec::new();
    let mut inferred_pass_keywords = BTreeMap::new();
    let mut raw_stage_count = 0usize;
    let prior = previous.and_then(|lib| lib.shaders.first());
    let mut default_keywords = BTreeMap::new();
    for kw in &parsed.keywords {
        default_keywords.insert(kw.name.clone(), kw.default_value.clone());
    }

    for pass in &parsed.explicit_passes {
        if header.stripper.should_strip(
            &pass.pass_name,
            &BTreeMap::new(),
            req.platform.as_deref(),
            req.quality.as_deref(),
        ) {
            continue;
        }
        let mut stage_entries: Vec<(Stage, &str)> = Vec::new();
        if let Some(cs) = pass.compute_entry.as_deref() {
            stage_entries.push((Stage::Compute, cs));
        } else {
            if let Some(vs) = pass.vertex_entry.as_deref() {
                stage_entries.push((Stage::Vertex, vs));
            }
            if let Some(fs) = pass.fragment_entry.as_deref() {
                stage_entries.push((Stage::Fragment, fs));
            }
        }
        let mut scope_kws = match prior.and_then(|s| s.inferred_pass_keywords.get(&pass.pass_name)) {
            Some(keywords) => keywords.clone(),
            None => infer_entries_keyword_scope(&resolver, &root_mod, &stage_entries, parsed)?,
        };
        scope_kws.sort();
        inferred_pass_keywords.insert(pass.pass_name.clone(), scope_kws.clone());
        let combos = expand_non_surface_variants(&scope_kws, &parsed.keywords);

        for vals in combos {
            let mut merged = default_keywords.clone();
            for (k, v) in &vals {
                merged.insert(k.clone(), v.clone());
            }
            if header.stripper.should_strip(
                &pass.pass_name,
                &merged,
                req.platform.as_deref(),
                req.quality.as_deref(),
            ) {
                continue;
            }
            let key_hash = compute_variant_key_hash(&pass.pass_name, &vals, Some(&scope_kws));
            if let Some(lib) = previous
                && let Some(cached) = prior.and_then(|shader| {
                    shader.variants.iter().find(|v| {
                        v.pass == pass.pass_name
                            && v.variant_key_hash == key_hash
                            && v.values == vals
                    })
                })
            {
                let mut variant = cached.clone();
                for stage in &mut variant.stages {
                    stage.blob_index = intern_blob(lib.blobs[stage.blob_index as usize].clone());
                    raw_stage_count += 1;
                }
                variants.push(variant);
                continue;
            }
            let mut compiled_stages = Vec::new();
            let all_bindings = if let Some(cs_entry) = &pass.compute_entry {
                let cs = compile_specialized_stage(
                    &resolver,
                    &root_mod,
                    Stage::Compute,
                    cs_entry,
                    &vals,
                    parsed,
                )?;
                let bindings = cs.bindings.clone();
                let blob = emit_stage_blob(root, source_path, &pass.role, &bindings, &cs, target)
                    .map_err(|e| ShaderCompileDiagnostic {
                        file: source_path.to_owned(),
                        line: 1,
                        column: 1,
                        message: e.to_string(),
                    })?;
                raw_stage_count += 1;
                compiled_stages.push(CompiledStageRef {
                    kind: Stage::Compute,
                    entry: cs.entry,
                    blob_index: intern_blob(blob),
                    constants: cs.constants,
                    inputs: cs.inputs,
                    workgroup_size: cs.workgroup_size,
                });
                bindings
            } else {
                let vs_entry = pass.vertex_entry.as_deref().ok_or_else(|| ShaderCompileDiagnostic {
                    file: source_path.to_owned(),
                    line: 1,
                    column: 1,
                    message: format!("pass '{}' requires either compute or vertex entry", pass.pass_name),
                })?;
                let vs = compile_specialized_stage(
                    &resolver,
                    &root_mod,
                    Stage::Vertex,
                    vs_entry,
                    &vals,
                    parsed,
                )?;
                let fs = match &pass.fragment_entry {
                    Some(fs_entry) => Some(compile_specialized_stage(
                        &resolver,
                        &root_mod,
                        Stage::Fragment,
                        fs_entry,
                        &vals,
                        parsed,
                    )?),
                    None => None,
                };
                let bindings =
                    merge_stage_bindings(&vs.bindings, fs.as_ref().map(|f| f.bindings.as_slice()));
                let vs_blob =
                    emit_stage_blob(root, source_path, &pass.role, &bindings, &vs, target)
                        .map_err(|e| ShaderCompileDiagnostic {
                            file: source_path.to_owned(),
                            line: 1,
                            column: 1,
                            message: e.to_string(),
                        })?;
                raw_stage_count += 1;
                compiled_stages.push(CompiledStageRef {
                    kind: Stage::Vertex,
                    entry: vs.entry,
                    blob_index: intern_blob(vs_blob),
                    constants: vs.constants,
                    inputs: vs.inputs,
                    workgroup_size: vs.workgroup_size,
                });
                if let Some(fs_stage) = fs {
                    let fs_blob = emit_stage_blob(
                        root,
                        source_path,
                        &pass.role,
                        &bindings,
                        &fs_stage,
                        target,
                    )
                    .map_err(|e| ShaderCompileDiagnostic {
                        file: source_path.to_owned(),
                        line: 1,
                        column: 1,
                        message: e.to_string(),
                    })?;
                    raw_stage_count += 1;
                    compiled_stages.push(CompiledStageRef {
                        kind: Stage::Fragment,
                        entry: fs_stage.entry,
                        blob_index: intern_blob(fs_blob),
                        constants: fs_stage.constants,
                        inputs: fs_stage.inputs,
                        workgroup_size: fs_stage.workgroup_size,
                    });
                }
                bindings
            };

            variants.push(CompiledVariant {
                pass: pass.pass_name.clone(),
                role: pass.role.clone(),
                variant_key_hash: key_hash,
                values: vals,
                bindings: all_bindings,
                stages: compiled_stages,
                capabilities: ShaderCapabilities::default(),
                default_render_state: pass.render_state,
            });
        }
    }

    let unique_blob_count = blobs.len();
    Ok(SingleShaderBuildResult {
        entry: ShaderEntry {
            uid,
            path: req.manifest_path.clone(),
            name: header.name.clone(),
            domain: parsed.domain,
            hidden: parsed.hidden,
            category: parsed.category.clone(),
            post_stage: parsed.post_stage,
            post_order: parsed.post_order,
            shading_model: parsed.shading_model,
            lock_static_switches: true,
            default_render_state: parsed.default_render_state,
            layout: parsed.layout.clone(),
            inferred_pass_keywords,
            default_keywords,
            extra_passes: Vec::new(),
            variants,
        },
        blobs,
        ui_schema: parsed.ui_schema.clone(),
        raw_stage_count,
        unique_blob_count,
    })
}

/// Compiles a single 2.0 Surface or non-Surface single-file `.wesl` shader into `FLXSHD02` format.
/// Returns structured `ShaderCompileDiagnostic` on legacy `[passes.*]`/`[variants.*]` manifests or source errors.
pub fn compile_single_shader_v2(
    root: &Path,
    sources: &ProjectSources,
    req: &ShaderCompileRequestV2,
    target: ShaderTarget,
) -> std::result::Result<SingleShaderBuildResult, ShaderCompileDiagnostic> {
    let input = prepare_shader(root, sources, req)?;
    let modules = ShaderModules::new(root, sources)?;
    compile_prepared_shader(root, &modules, input, req, target, None, &Default::default())
}

/// Read the header and source once so a concurrent edit cannot change the bytes
/// between computing the cache key and invoking the compiler.
pub fn prepare_shader(
    root: &Path,
    sources: &ProjectSources,
    req: &ShaderCompileRequestV2,
) -> std::result::Result<ShaderInput, ShaderCompileDiagnostic> {
    let manifest_text = read_text(root, sources, &req.manifest_path).map_err(|e| {
        ShaderCompileDiagnostic {
            file: req.manifest_path.clone(),
            line: 1,
            column: 1,
            message: e.to_string(),
        }
    })?;
    if manifest_text.contains("[passes.") || manifest_text.contains("[variants.") {
        return Err(ShaderCompileDiagnostic {
            file: req.manifest_path.clone(),
            line: 1,
            column: 1,
            message: "legacy '[passes.*]' / '[variants.*]' manifest format has been retired; use a 2-line ShaderHeaderV2 (.shader.toml) with '@shader(domain(...), hidden)', '@keyword'/'@enum_keyword', and '@pass(role(...))' in the .wesl file".into(),
        });
    }
    let header = ShaderHeaderV2::parse(&manifest_text, &req.manifest_path).map_err(|e| {
        ShaderCompileDiagnostic {
            file: req.manifest_path.clone(),
            line: 1,
            column: 1,
            message: e.to_string(),
        }
    })?;
    let uid = header.resolved_uid(&req.manifest_path).map_err(|e| {
        ShaderCompileDiagnostic {
            file: req.manifest_path.clone(),
            line: 1,
            column: 1,
            message: e.to_string(),
        }
    })?;
    let source_path = resolve_rel(&req.manifest_path, &header.source);
    if !source_path.ends_with(".wesl") {
        return Err(ShaderCompileDiagnostic {
            file: req.manifest_path.clone(),
            line: 1,
            column: 1,
            message: format!("shader source '{source_path}' must use the .wesl extension"),
        });
    }
    let wesl_text = read_text(root, sources, &source_path).map_err(|e| {
        ShaderCompileDiagnostic {
            file: source_path.clone(),
            line: 1,
            column: 1,
            message: e.to_string(),
        }
    })?;

    Ok(ShaderInput { manifest_text, header, uid, source_path, wesl_text })
}

pub fn compile_prepared_shader(
    root: &Path,
    modules: &ShaderModules,
    input: ShaderInput,
    req: &ShaderCompileRequestV2,
    target: ShaderTarget,
    previous: Option<&ShaderLibraryV2>,
    imports: &std::cell::RefCell<BTreeSet<String>>,
) -> std::result::Result<SingleShaderBuildResult, ShaderCompileDiagnostic> {
    let ShaderInput { header, uid, source_path, wesl_text, .. } = input;
    let parsed: ParsedSurfaceShader =
        parse_surface_wesl(uid, &header.name, &source_path, &wesl_text)?;
    let is_eval_post = parsed.domain == ShaderDomain::PostProcess
        && parsed.hooks.eval_post
        && parsed.explicit_passes.is_empty();
    if !parsed.explicit_passes.is_empty()
        || (!parsed.domain.is_surface() && !parsed.hooks.eval_surface && !is_eval_post)
    {
        return compile_non_surface_shader_v2(
            root,
            modules.resolver(false, imports),
            req,
            &header,
            uid,
            &source_path,
            &parsed,
            target,
            previous,
        );
    }

    let mut resolver = modules.resolver(true, imports);
    let user_mod_name = if is_eval_post {
        "__falx_user_post"
    } else {
        "__falx_user_surface"
    };
    resolver.add_module(
        ModulePath::new(PathOrigin::Absolute, vec![user_mod_name.into()]),
        Cow::Owned(parsed.cleaned_wesl.clone()),
    );

    let synth_passes = if is_eval_post {
        synthesize_post_passes(&parsed, &format!("package::{user_mod_name}"))
    } else {
        synthesize_surface_passes(&parsed, &format!("package::{user_mod_name}"))
    };
    let mut blobs: Vec<StageBlob> = Vec::new();
    let mut intern_blob = |blob: StageBlob| -> u32 {
        if let Some(pos) = blobs.iter().position(|b| b.hash == blob.hash) {
            return pos as u32;
        }
        let idx = blobs.len() as u32;
        blobs.push(blob);
        idx
    };

    let mut inferred_pass_keywords: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut variants: Vec<CompiledVariant> = Vec::new();
    let mut raw_stage_count = 0usize;

    // Default keyword values from `.wesl` declarations
    let mut default_kw_values: BTreeMap<String, VariantValue> = BTreeMap::new();
    if !is_eval_post {
        default_kw_values.insert(
            "USE_ALPHA_MASK".into(),
            VariantValue::Bool(parsed.default_render_state.blend.is_alpha_mask()),
        );
        default_kw_values.insert("USE_PLANAR_CLIP".into(), VariantValue::Bool(false));
    }
    for kw in &parsed.keywords {
        default_kw_values.insert(kw.name.clone(), kw.default_value.clone());
    }

    let request_sets: Vec<BTreeMap<String, VariantValue>> = if req.variant_sets.is_empty() {
        vec![BTreeMap::new()]
    } else {
        req.variant_sets.clone()
    };

    for pass in &synth_passes {
        if header.stripper.should_strip(
            &pass.pass_name,
            &BTreeMap::new(),
            req.platform.as_deref(),
            req.quality.as_deref(),
        ) {
            continue;
        }
        let pass_mod_name = format!("__falx_pass_{}", pass.pass_name);
        let pass_mod_path = ModulePath::new(PathOrigin::Absolute, vec![pass_mod_name]);
        resolver.add_module(pass_mod_path.clone(), Cow::Owned(pass.wrapper_wesl.clone()));

        let prior = previous.and_then(|lib| lib.shaders.first());
        let scope_kws = match prior.and_then(|s| s.inferred_pass_keywords.get(&pass.pass_name)) {
            Some(keywords) => keywords.clone(),
            None => infer_pass_keyword_scope(&resolver, &pass_mod_path, pass, &parsed)?,
        };
        inferred_pass_keywords.insert(pass.pass_name.clone(), scope_kws.clone());

        // Deduplicate requested tuples projected onto this pass's auto-inferred keyword scope!
        let mut seen_key_hashes: BTreeSet<u64> = BTreeSet::new();
        for req_vals in &request_sets {
            let mut merged = default_kw_values.clone();
            for (k, v) in req_vals {
                merged.insert(k.clone(), v.clone());
            }
            if header.stripper.should_strip(
                &pass.pass_name,
                &merged,
                req.platform.as_deref(),
                req.quality.as_deref(),
            ) {
                continue;
            }
            // Project onto inferred scope (plus keep explicit pass-local defaults).
            let mut scoped_vals = BTreeMap::new();
            for kw in &scope_kws {
                if let Some(v) = merged.get(kw) {
                    scoped_vals.insert(kw.clone(), v.clone());
                }
            }
            let key_hash = compute_variant_key_hash(&pass.pass_name, &scoped_vals, Some(&scope_kws));
            if !seen_key_hashes.insert(key_hash) {
                continue;
            }

            // Only reuse variants after the caller validated the compiler, target,
            // source, stripper and transitive imports. Keep the requested order and
            // only intern referenced stages (a release can be a strict subset).
            if let Some(lib) = previous
                && let Some(cached) = prior.and_then(|shader| shader.variants.iter().find(|v| {
                    v.pass == pass.pass_name && v.variant_key_hash == key_hash && v.values == scoped_vals
                }))
            {
                let mut variant = cached.clone();
                for stage in &mut variant.stages {
                    stage.blob_index = intern_blob(lib.blobs[stage.blob_index as usize].clone());
                    raw_stage_count += 1;
                }
                variants.push(variant);
                continue;
            }

            let vs = compile_specialized_stage(
                &resolver,
                &pass_mod_path,
                Stage::Vertex,
                &pass.vertex_entry,
                &merged,
                &parsed,
            )?;
            let fs = match &pass.fragment_entry {
                Some(entry) => Some(compile_specialized_stage(
                    &resolver,
                    &pass_mod_path,
                    Stage::Fragment,
                    entry,
                    &merged,
                    &parsed,
                )?),
                None => None,
            };

            let all_bindings = merge_stage_bindings(&vs.bindings, fs.as_ref().map(|f| f.bindings.as_slice()));
            let is_transparent = pass.default_render_state.blend.is_transparent();
            let is_skinned = pass.pass_name == "velocity_skinned";
            let mut caps: ShaderCapabilities = reflect_variant_capabilities(
                &parsed,
                &vs,
                fs.as_ref(),
                &merged,
                is_transparent,
                is_skinned,
            );
            if is_eval_post {
                caps.supports_deferred = false;
                caps.can_fallback_default_shadow_depth = false;
            }

            // Dynamic pass role refinement for alpha-masked geometric passes
            let resolved_role = match pass.pass_name.as_str() {
                "shadow" if caps.has_alpha_clip => "shadow_mask".to_owned(),
                "pre_depth" if caps.has_alpha_clip => "pre_depth_mask".to_owned(),
                "velocity" if caps.has_alpha_clip => "velocity_mask".to_owned(),
                "velocity_skinned" if caps.has_alpha_clip => "velocity_skinned_mask".to_owned(),
                "planar" if caps.has_alpha_clip => "pre_depth_planar_mask".to_owned(),
                _ => pass.role.clone(),
            };

            let mut stages = Vec::new();
            let vs_blob = emit_stage_blob(root, &source_path, &resolved_role, &all_bindings, &vs, target)
                .map_err(|e| ShaderCompileDiagnostic {
                    file: source_path.clone(),
                    line: 1,
                    column: 1,
                    message: e.to_string(),
                })?;
            raw_stage_count += 1;
            let vs_blob_idx = intern_blob(vs_blob);
            stages.push(CompiledStageRef {
                kind: Stage::Vertex,
                entry: vs.entry,
                blob_index: vs_blob_idx,
                constants: vs.constants,
                inputs: vs.inputs,
                workgroup_size: [1, 1, 1],
            });

            if let Some(f) = fs {
                let fs_blob =
                    emit_stage_blob(root, &source_path, &resolved_role, &all_bindings, &f, target)
                        .map_err(|e| ShaderCompileDiagnostic {
                            file: source_path.clone(),
                            line: 1,
                            column: 1,
                            message: e.to_string(),
                        })?;
                raw_stage_count += 1;
                let fs_blob_idx = intern_blob(fs_blob);
                stages.push(CompiledStageRef {
                    kind: Stage::Fragment,
                    entry: f.entry,
                    blob_index: fs_blob_idx,
                    constants: f.constants,
                    inputs: f.inputs,
                    workgroup_size: [1, 1, 1],
                });
            }

            variants.push(CompiledVariant {
                pass: pass.pass_name.clone(),
                role: resolved_role,
                variant_key_hash: key_hash,
                values: scoped_vals,
                bindings: all_bindings,
                stages,
                capabilities: caps,
                default_render_state: pass.default_render_state,
            });
        }
    }

    let unique_blob_count = blobs.len();
    let entry = ShaderEntry {
        uid,
        path: req.manifest_path.clone(),
        name: header.name,
        domain: parsed.domain,
        hidden: parsed.hidden,
        category: parsed.category.clone(),
        post_stage: parsed.post_stage,
        post_order: parsed.post_order,
        shading_model: parsed.shading_model,
        lock_static_switches: parsed.lock_static_switches,
        default_render_state: parsed.default_render_state,
        layout: parsed.layout,
        inferred_pass_keywords,
        default_keywords: default_kw_values,
        extra_passes: parsed.extra_passes.into_iter().map(|e| e.desc).collect(),
        variants,
    };

    Ok(SingleShaderBuildResult {
        entry,
        blobs,
        ui_schema: parsed.ui_schema,
        raw_stage_count,
        unique_blob_count,
    })
}

/// Compiles a set of 2.0 shaders into a single Blake3-deduplicated `FLXSHD02` `ShaderLibraryV2`.
pub fn build_library_v2(
    root: &Path,
    sources: &ProjectSources,
    requests: &[ShaderCompileRequestV2],
    target: ShaderTarget,
    include_ui_schemas: bool,
) -> std::result::Result<ShaderLibraryV2, ShaderCompileDiagnostic> {
    let mut lib = ShaderLibraryV2 {
        blobs: Vec::new(),
        shaders: Vec::new(),
        ui_schemas: include_ui_schemas.then(Vec::new),
    };
    for req in requests {
        let single = compile_single_shader_v2(root, sources, req, target)?;
        lib.upsert_shader(
            single.entry,
            &single.blobs,
            include_ui_schemas.then_some(single.ui_schema),
        )
        .map_err(|e| ShaderCompileDiagnostic {
            file: req.manifest_path.clone(),
            line: 1,
            column: 1,
            message: e.to_string(),
        })?;
    }
    Ok(lib)
}

pub fn summarize_shader_audit(res: &SingleShaderBuildResult) -> ShaderAuditEntry {
    let mut passes = Vec::new();
    for (pass_name, kws) in &res.entry.inferred_pass_keywords {
        let pass_vars: Vec<&CompiledVariant> = res
            .entry
            .variants
            .iter()
            .filter(|v| &v.pass == pass_name)
            .collect();
        let role = pass_vars
            .first()
            .map_or_else(String::new, |v| v.role.clone());
        let fallback_default_variants = pass_vars
            .iter()
            .filter(|v| v.capabilities.can_fallback_default_shadow_depth)
            .count();
        let custom_wpo_or_clip_variants = pass_vars.len().saturating_sub(fallback_default_variants);
        passes.push(PassAuditSummary {
            pass: pass_name.clone(),
            role,
            inferred_keywords: kws.clone(),
            variant_count: pass_vars.len(),
            fallback_default_variants,
            custom_wpo_or_clip_variants,
        });
    }
    let dedup_ratio = if res.raw_stage_count == 0 {
        0.0
    } else {
        1.0 - (res.unique_blob_count as f32 / res.raw_stage_count as f32)
    };
    ShaderAuditEntry {
        uid: res.entry.uid,
        path: res.entry.path.clone(),
        name: res.entry.name.clone(),
        domain: res.entry.domain.as_str().to_owned(),
        shading_model: res.entry.shading_model.as_str().to_owned(),
        material_stride_bytes: res.entry.layout.stride_bytes,
        texture_count: res.entry.layout.textures.len(),
        sampler_count: res.entry.layout.samplers.len(),
        total_variants: res.entry.variants.len(),
        raw_stages: res.raw_stage_count,
        unique_blobs: res.unique_blob_count,
        dedup_ratio,
        passes,
    }
}

/// Checks whether a `.shader.toml` text is a minimal 2.0 header (no `[passes]` table).
pub fn is_shader_manifest_v2(toml_str: &str) -> bool {
    toml::from_str::<ShaderHeaderV2>(toml_str).is_ok()
}

/// Utility helper for tests & tools to verify `BindingKind` support without unused import warnings.
pub fn is_sampled_texture_kind(kind: BindingKind) -> bool {
    matches!(
        kind,
        BindingKind::Texture2D
            | BindingKind::Texture2DArray
            | BindingKind::Texture3D
            | BindingKind::TextureCube
            | BindingKind::DepthTexture2D
    )
}

use crate::{
    Result,
    export::Target,
    shader_build::{self, ShaderTarget},
};
use falx_build::{
    cook::{CookStats, LazyCooker},
    meta::CookPlatform,
    pak::build_paks_v3,
    project::MaterialToml,
};
use falx_editor::project::DirectoryProject;
const MAX_PROJECT_BYTES: usize = 256 * 1024 * 1024;
use falx_runtime::fileloader::{
    cooked::{AlphaMode, CookedAsset},
    shader::{ShaderArtifact, ShaderLibrary, ShaderRequest, VariantValue},
    uid::{AssetUid, ResourceKind, builtin_uids},
};
use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    fs,
    io::Read,
    path::Path,
};

pub const LIT: &str = "engine/lit.shader.toml";
pub const SHADOW: &str = "engine/shadow.shader.toml";
pub const SKYBOX: &str = "engine/skybox.shader.toml";
pub const TONE_MAP: &str = "engine/tone-map.shader.toml";
const POST: &str = "engine/post.shader.toml";
const VELOCITY: &str = "engine/velocity.shader.toml";

fn read_bounded(path: &Path, limit: usize) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    fs::File::open(path)?
        .take(limit as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > limit {
        return Err(format!("{} exceeds the project source limit", path.display()).into());
    }
    Ok(bytes)
}

fn collect_directory_files(directory: &Path) -> Result<BTreeMap<String, Vec<u8>>> {
    let root = directory.canonicalize()?;
    let mut pending = vec![root.clone()];
    let mut visited = HashSet::from([root.clone()]);
    let mut files = BTreeMap::new();
    let mut remaining = MAX_PROJECT_BYTES;
    while let Some(dir) = pending.pop() {
        for item in fs::read_dir(&dir)? {
            let item = item?;
            let fname = item.file_name();
            let name_lossy = fname.to_string_lossy();
            let path = item.path();
            let rel = path
                .strip_prefix(&root)?
                .to_str()
                .ok_or("non UTF-8 project path")?
                .replace('\\', "/");
            // Ignore root scripts/ directory (reserved for future scripting) and hidden OS files other than .falx/.
            // Thumbnails and lazy cooker outputs are derived. Counting them
            // as source makes a valid project fail on the second build.
            if matches!(rel.as_str(), "scripts" | ".falx/cache" | ".falx/thumbnails") {
                continue;
            }
            if name_lossy.starts_with('.') && rel != ".falx" && !rel.starts_with(".falx/") {
                continue;
            }
            let kind = item.file_type()?;
            if kind.is_dir() {
                let canonical = path.canonicalize()?;
                if canonical.starts_with(&root) && visited.insert(canonical) {
                    pending.push(path);
                }
            } else if kind.is_file() {
                let bytes = read_bounded(&path, remaining)?;
                remaining -= bytes.len();
                files.insert(rel, bytes);
            }
        }
    }
    Ok(files)
}

/// Loads a `DirectoryProject` from either a project directory on disk (containing `project.toml`)
/// or a project `.zip` archive.
pub fn load_project(path: &Path) -> Result<DirectoryProject> {
    if path.is_dir() {
        if !path.join("project.toml").is_file() {
            return Err(format!(
                "project directory {} is missing project.toml",
                path.display()
            )
            .into());
        }
        let files = collect_directory_files(path)?;
        Ok(DirectoryProject::from_files(files)?)
    } else if path.is_file() {
        let bytes = read_bounded(path, MAX_PROJECT_BYTES)?;
        if bytes.starts_with(b"PK\x03\x04") {
            Ok(DirectoryProject::from_zip_bytes(&bytes)?)
        } else {
            Err(format!(
                "{} is not a Falx directory project or ZIP archive (legacy project.falx was removed)",
                path.display()
            )
            .into())
        }
    } else {
        Err(format!("project path not found: {}", path.display()).into())
    }
}

/// Retain only content-addressed hits for this target and this revision.
/// Bound optional cache reads independently from the authoring files. If it
/// doesn't all fit, the lazy cooker will regenerate any omitted entries.
pub fn load_for_platform(path: &Path, platform: CookPlatform) -> Result<DirectoryProject> {
    let mut project = load_project(path)?;
    if path.is_dir() {
        let root = path.canonicalize()?;
        let mut remaining = MAX_PROJECT_BYTES;
        let cooker = LazyCooker::new(&mut project.files, &project.registry);
        for record in project.registry.records.values() {
            let key = cooker.cache_path(record, platform)?;
            let file = root.join(&key);
            let Ok(actual) = file.canonicalize() else {
                continue;
            };
            if !actual.starts_with(&root)
                || !actual.is_file()
                || actual.metadata()?.len() > remaining as u64
            {
                continue;
            }
            let bytes = read_bounded(&actual, remaining)?;
            remaining -= bytes.len();
            cooker.files.insert(key, bytes);
        }
    }
    Ok(project)
}

/// Flushes generated `.meta`, `.falx/registry.json`, `.falx/manifest.json`, and `.falx/cache/`
/// files back to the on-disk project directory so subsequent runs hit the lazy derived cache.
pub fn sync_derived_to_disk(directory: &Path, project: &DirectoryProject) -> Result<()> {
    if !directory.is_dir() {
        return Ok(());
    }
    for (rel, bytes) in &project.files {
        if rel.starts_with(".falx/") || rel.ends_with(".meta") {
            let full = directory.join(rel);
            if full.is_file() && fs::read(&full).ok().as_deref() == Some(bytes.as_slice()) {
                continue;
            }
            if let Some(parent) = full.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::write(full, bytes)?;
        }
    }
    let manifest_path = directory.join(".falx/manifest.json");
    if let Some(parent) = manifest_path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(manifest_path, project.http_manifest_json()?)?;
    Ok(())
}

fn lit_request(use_base_color_texture: bool, use_alpha_mask: bool) -> ShaderRequest {
    let mut req = ShaderRequest::new(LIT);
    req.material.insert(
        "USE_BASE_COLOR_TEXTURE".into(),
        VariantValue::Bool(use_base_color_texture),
    );
    req.material
        .insert("USE_ALPHA_MASK".into(), VariantValue::Bool(use_alpha_mask));
    req
}

/// Builds the built-in Web shader library embedded alongside the browser editor (`dist/editor/shaders.fshader`).
pub fn editor_shader_library(root: &Path) -> Result<ShaderLibrary> {
    let requests = vec![
        lit_request(false, false),
        lit_request(true, false),
        lit_request(false, true),
        lit_request(true, true),
        ShaderRequest::new(SHADOW),
        ShaderRequest::new(SKYBOX),
        ShaderRequest::new(TONE_MAP),
        ShaderRequest::new(POST),
        ShaderRequest::new(VELOCITY),
    ];
    let mut library =
        shader_build::build_assets(root, &BTreeMap::new(), &requests, ShaderTarget::Web)?;
    library
        .shader_uids
        .insert(builtin_uids::lit_shader().to_canonical(), LIT.into());
    Ok(library)
}

fn shader_declared_variants(bytes: &[u8]) -> BTreeSet<String> {
    let Ok(text) = std::str::from_utf8(bytes) else {
        return BTreeSet::new();
    };
    let Ok(val) = toml::from_str::<toml::Value>(text) else {
        return BTreeSet::new();
    };
    val.get("variants")
        .and_then(|v| v.as_table())
        .map(|tbl| tbl.keys().cloned().collect())
        .unwrap_or_default()
}

fn custom_shader_request(
    shader_path: &str,
    declared: &BTreeSet<String>,
    use_base_color_texture: bool,
    use_alpha_mask: bool,
) -> ShaderRequest {
    let mut req = ShaderRequest::new(shader_path);
    if declared.contains("USE_BASE_COLOR_TEXTURE") {
        req.material.insert(
            "USE_BASE_COLOR_TEXTURE".into(),
            VariantValue::Bool(use_base_color_texture),
        );
    }
    if declared.contains("USE_ALPHA_MASK") {
        req.material
            .insert("USE_ALPHA_MASK".into(), VariantValue::Bool(use_alpha_mask));
    }
    req
}

/// Builds the minimal shader library required by `project` for `target`, including any
/// project-owned `.shader.toml` + `.wesl` assets referenced by materials or registered in `assets/`.
pub fn project_shader_library(
    root: &Path,
    project: &DirectoryProject,
    target: ShaderTarget,
) -> Result<ShaderLibrary> {
    let mut lit_combos = BTreeSet::new();
    lit_combos.insert((false, false));

    let mut custom_shaders: BTreeMap<AssetUid, String> = BTreeMap::new();
    let mut custom_combos: BTreeMap<String, BTreeSet<(bool, bool)>> = BTreeMap::new();
    for rec in project.registry.records.values() {
        if rec.kind == ResourceKind::ShaderLibrary && !rec.is_builtin {
            custom_shaders.insert(rec.uid, rec.source_file.clone());
            let entry = custom_combos.entry(rec.source_file.clone()).or_default();
            entry.insert((false, false));
            entry.insert((true, false));
        }
    }

    for (path, bytes) in &project.files {
        if path.starts_with("assets/") && path.ends_with(".material.toml") {
            let mat = MaterialToml::parse(path, bytes)?;
            let combo = (
                mat.base_color_texture.is_some(),
                mat.alpha_mode == AlphaMode::Mask,
            );
            if let Some(custom_path) = custom_shaders.get(&mat.shader) {
                custom_combos
                    .entry(custom_path.clone())
                    .or_default()
                    .insert(combo);
            } else {
                lit_combos.insert(combo);
            }
        }
    }
    // Embedded glTF model materials may also use base color textures.
    if project
        .registry
        .records
        .values()
        .any(|r| r.kind == ResourceKind::Material && r.source_file.ends_with(".glb"))
    {
        lit_combos.insert((true, false));
    }

    let mut requests = Vec::new();
    for (tex, mask) in lit_combos {
        requests.push(lit_request(tex, mask));
    }
    for (shader_path, combos) in &custom_combos {
        let declared = project
            .files
            .get(shader_path)
            .map(|b| shader_declared_variants(b))
            .unwrap_or_default();
        for &(tex, mask) in combos {
            requests.push(custom_shader_request(shader_path, &declared, tex, mask));
        }
    }
    requests.push(ShaderRequest::new(SHADOW));
    requests.push(ShaderRequest::new(SKYBOX));
    requests.push(ShaderRequest::new(TONE_MAP));
    requests.push(ShaderRequest::new(POST));
    requests.push(ShaderRequest::new(VELOCITY));

    let shader_sources: BTreeMap<String, Vec<u8>> = project
        .files
        .iter()
        .filter(|(k, _)| k.ends_with(".wesl") || k.ends_with(".shader.toml"))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();

    let mut library = shader_build::build_assets(root, &shader_sources, &requests, target)?;
    library
        .shader_uids
        .insert(builtin_uids::lit_shader().to_canonical(), LIT.into());
    for (uid, path) in custom_shaders {
        library.shader_uids.insert(uid.to_canonical(), path);
    }
    Ok(library)
}

pub fn cook_project(
    project: &mut DirectoryProject,
    platform: CookPlatform,
) -> Result<(BTreeMap<AssetUid, CookedAsset>, CookStats)> {
    let entry = project.manifest.entry_scene;
    let mut cooker = LazyCooker::new(&mut project.files, &project.registry);
    let cooked = cooker.cook_closure(&[entry], platform)?;
    let stats = cooker.stats;
    Ok((cooked, stats))
}

pub fn build_paks(
    root: &Path,
    project: &mut DirectoryProject,
    target: Target,
) -> Result<(BTreeMap<String, Vec<u8>>, ShaderLibrary)> {
    let library = project_shader_library(root, project, target.shader_target())?;
    let entry = project.manifest.entry_scene;
    let settings = project.settings.clone();
    let web_lib = (target == Target::Web).then_some(&library);
    let paks = build_paks_v3(
        &mut project.files,
        &project.registry,
        &[entry],
        target.package_id(),
        &settings,
        web_lib,
    )?;
    Ok((paks, library))
}

pub fn paks_manifest_json(paks: &BTreeMap<String, Vec<u8>>) -> Vec<u8> {
    let mut out = String::from("[");
    for (idx, name) in paks.keys().enumerate() {
        if idx > 0 {
            out.push(',');
        }
        out.push('"');
        for ch in name.chars() {
            match ch {
                '\\' => out.push_str("\\\\"),
                '"' => out.push_str("\\\""),
                other => out.push(other),
            }
        }
        out.push('"');
    }
    out.push(']');
    out.into_bytes()
}

pub fn verification_shader(root: &Path, target: ShaderTarget) -> Result<Vec<u8>> {
    let library = shader_build::build_assets(
        root,
        &BTreeMap::new(),
        &[ShaderRequest::new("compute-check.shader.toml")],
        target,
    )?;
    let stage = library
        .variants
        .first()
        .and_then(|variant| variant.stages.first())
        .ok_or("missing compute verification stage")?;
    match &stage.artifact {
        ShaderArtifact::Wgsl(source) => Ok(library.sources[source].as_bytes().to_vec()),
        ShaderArtifact::Dxil(bytes) => Ok(bytes.clone()),
        ShaderArtifact::Spirv(words) => {
            Ok(words.iter().flat_map(|word| word.to_le_bytes()).collect())
        }
    }
}

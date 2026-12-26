//! One validated FLXSHD02 object per shader, shared by editor, hot reload and export.
use crate::Result;
use falx_build::store::{DiskWorkspaceStore, WorkspaceStore};
use falx_runtime::{
    fileloader::shader_v2::ShaderLibraryV2,
    foundation::binary::{hex_encode, sha256},
};
use falx_shader_build::{
    ProjectSources, ShaderCompileRequestV2, ShaderTarget,
    frontend::ShaderCompileDiagnostic,
    v2::{ShaderModules, compile_prepared_shader, prepare_shader},
};
use serde::{Deserialize, Serialize};
use std::{cell::RefCell, collections::BTreeMap, path::Path};

#[derive(Serialize, Deserialize)]
struct Index {
    source: String,
    variants: String,
    imports: BTreeMap<String, String>,
    hash: String,
}

pub struct CookedShader {
    pub library: ShaderLibraryV2,
    pub hash: String,
    pub relative: String,
    pub shared: bool,
    pub hit: bool,
}

fn digest(bytes: &[u8]) -> String {
    hex_encode(&sha256(bytes))
}

fn read_cache(
    store: &dyn WorkspaceStore,
    folder: &str,
    index: &str,
    source: &str,
    modules: &ShaderModules,
) -> Option<(Index, ShaderLibraryV2)> {
    let entry: Index = serde_json::from_slice(&store.read_file(index).ok()?).ok()?;
    if entry.source != source
        || entry.hash.len() != 64
        || !entry.hash.bytes().all(|b| b.is_ascii_hexdigit())
        || entry
            .imports
            .iter()
            .any(|(name, hash)| modules.hash(name) != Some(hash))
    {
        return None;
    }
    let bytes = store
        .read_file(&format!("{folder}/{}.fshader", entry.hash))
        .ok()?;
    if digest(&bytes) != entry.hash {
        return None;
    }
    let lib = ShaderLibraryV2::decode(&bytes).ok()?;
    if lib.shaders.len() != 1 || lib.ui_schemas.as_ref()?.len() != 1 {
        return None;
    }
    Some((entry, lib))
}

pub fn cook(
    root: &Path,
    project: &dyn WorkspaceStore,
    sources: &ProjectSources,
    requests: &[ShaderCompileRequestV2],
    target: ShaderTarget,
) -> Result<Vec<CookedShader>> {
    let engine = DiskWorkspaceStore::new(root)?;
    let modules = ShaderModules::new(root, sources)?;
    let compiler = falx_shader_build::compiler_id(target);
    let mut output = Vec::with_capacity(requests.len());
    for req in requests {
        let shared =
            req.manifest_path.starts_with("engine/") && !sources.contains_key(&req.manifest_path);
        let (store, cache): (&dyn WorkspaceStore, _) = if shared {
            (&engine, "build/shader-cache")
        } else {
            (project, ".falx/cache/shaders")
        };
        let platform = req.platform.as_deref().unwrap_or(match target {
            ShaderTarget::Web => "web",
            ShaderTarget::Dx12 => "dx12",
            ShaderTarget::Vulkan => "vulkan",
        });
        if !matches!(platform, "web" | "dx12" | "vulkan" | "android") {
            return Err(format!("unknown shader platform {platform}").into());
        }
        let folder = format!("{cache}/{platform}");
        let input = prepare_shader(root, sources, req)?;
        let source = digest(&serde_json::to_vec(&(
            &compiler,
            format!("{target:?}"),
            &req.manifest_path,
            input.fingerprint(),
            &req.platform,
            &req.quality,
        ))?);
        let variants = digest(&serde_json::to_vec(&req.variant_sets)?);
        let base = format!("{folder}/{}", input.uid.to_canonical());
        let exact = format!("{base}-{variants}.json");
        let latest = format!("{base}.json");
        let previous = read_cache(store, &folder, &exact, &source, &modules)
            .or_else(|| read_cache(store, &folder, &latest, &source, &modules))
            .filter(|(_, lib)| {
                lib.shaders[0].uid == input.uid && lib.shaders[0].path == req.manifest_path
            });
        if previous
            .as_ref()
            .is_some_and(|(index, _)| index.variants == variants)
        {
            let (index, library) = previous.unwrap();
            output.push(CookedShader {
                relative: format!("{folder}/{}.fshader", index.hash),
                hash: index.hash,
                library,
                shared,
                hit: true,
            });
            continue;
        }

        // If only material keywords changed, retain the previously observed dependencies
        // and let the Surface compiler reuse the overlapping pass/keyword tuples.
        let imports = RefCell::new(
            previous
                .as_ref()
                .map(|(entry, _)| entry.imports.keys().cloned().collect())
                .unwrap_or_default(),
        );
        let single = compile_prepared_shader(
            root,
            &modules,
            input,
            req,
            target,
            previous.as_ref().map(|(_, lib)| lib),
            &imports,
        )?;
        let mut library = ShaderLibraryV2 {
            ui_schemas: Some(Vec::new()),
            ..Default::default()
        };
        library.upsert_shader(single.entry, &single.blobs, Some(single.ui_schema))?;
        let bytes = library.encode()?;
        let hash = digest(&bytes);
        let relative = format!("{folder}/{hash}.fshader");
        let index = Index {
            source,
            variants,
            hash: hash.clone(),
            imports: imports
                .into_inner()
                .into_iter()
                .map(|key| {
                    let value = modules
                        .hash(&key)
                        .expect("resolved external module")
                        .clone();
                    (key, value)
                })
                .collect(),
        };
        let metadata = serde_json::to_vec(&index)?;
        // Publish the immutable object before publishing either lookup pointer.
        if !store.read_file(&relative).is_ok_and(|old| old == bytes) {
            store.write_file_atomic(&relative, &bytes)?;
        }
        store.write_file_atomic(&exact, &metadata)?;
        store.write_file_atomic(&latest, &metadata)?;
        output.push(CookedShader {
            library,
            hash,
            relative,
            shared,
            hit: false,
        });
    }
    Ok(output)
}

pub fn combine(shaders: Vec<CookedShader>, editor: bool) -> Result<ShaderLibraryV2> {
    let mut result = ShaderLibraryV2 {
        ui_schemas: editor.then(Vec::new),
        ..Default::default()
    };
    for shader in shaders {
        let mut lib = shader.library;
        let schema = if editor {
            lib.ui_schemas.as_mut().and_then(Vec::pop)
        } else {
            None
        };
        result.upsert_shader(lib.shaders.remove(0), &lib.blobs, schema)?;
    }
    Ok(result)
}

pub fn single(
    root: &Path,
    project: &dyn WorkspaceStore,
    sources: &ProjectSources,
    request: &ShaderCompileRequestV2,
    target: ShaderTarget,
) -> std::result::Result<falx_shader_build::SingleShaderBuildResult, ShaderCompileDiagnostic> {
    let mut cooked = cook(
        root,
        project,
        sources,
        std::slice::from_ref(request),
        target,
    )
    .map_err(|err| match err.downcast::<ShaderCompileDiagnostic>() {
        Ok(diag) => *diag,
        Err(err) => ShaderCompileDiagnostic {
            file: request.manifest_path.clone(),
            line: 1,
            column: 1,
            message: err.to_string(),
        },
    })?;
    Ok(cooked.remove(0).into_single())
}

impl CookedShader {
    pub fn into_single(self) -> falx_shader_build::SingleShaderBuildResult {
        let mut lib = self.library;
        let entry = lib.shaders.remove(0);
        falx_shader_build::SingleShaderBuildResult {
            raw_stage_count: entry.variants.iter().map(|v| v.stages.len()).sum(),
            unique_blob_count: lib.blobs.len(),
            entry,
            blobs: lib.blobs,
            ui_schema: lib.ui_schemas.unwrap().remove(0),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use falx_build::store::MemoryWorkspaceStore;
    use falx_runtime::fileloader::shader::VariantValue;

    #[test]
    fn shader_cook_tracks_actual_imports_variants_and_corrupt_objects() {
        let root = crate::workspace_root();
        let store = MemoryWorkspaceStore::default();
        let mut req = ShaderCompileRequestV2::default_only("assets/local.shader.toml");
        let mut sources = ProjectSources::from([
            (
                req.manifest_path.clone(),
                b"name = 'Local'\nsource = 'local.wesl'\n".to_vec(),
            ),
            (
                "assets/local.wesl".into(),
                include_bytes!("../../assets/shaders/surface/unlit.wesl").to_vec(),
            ),
            (
                "engine/surface.wesl".into(),
                include_bytes!("../../assets/shaders/include/surface.wesl").to_vec(),
            ),
        ]);
        let run = |files: &ProjectSources, request: &ShaderCompileRequestV2| {
            cook(
                &root,
                &store,
                files,
                std::slice::from_ref(request),
                ShaderTarget::Web,
            )
            .unwrap()
            .remove(0)
        };
        let first = run(&sources, &req);
        assert!(!first.hit);
        sources.insert("assets/unrelated.wesl".into(), b"// unrelated".to_vec());
        assert!(run(&sources, &req).hit);
        sources
            .get_mut("engine/surface.wesl")
            .unwrap()
            .extend_from_slice(b"\n// edited import");
        assert!(!run(&sources, &req).hit);
        assert!(run(&sources, &req).hit);
        store.write_file_atomic(&first.relative, b"broken").unwrap();
        assert!(!run(&sources, &req).hit);
        let old = req.clone();
        req.variant_sets.push(BTreeMap::from([(
            "USE_ALPHA_MASK".into(),
            VariantValue::Bool(true),
        )]));
        let expanded = run(&sources, &req);
        assert!(!expanded.hit);
        assert!(
            expanded.library.shaders[0].variants.len() > first.library.shaders[0].variants.len()
        );
        let fresh = falx_shader_build::build_library_v2(
            &root,
            &sources,
            &[req.clone()],
            ShaderTarget::Web,
            false,
        )
        .unwrap();
        let release = combine(vec![expanded], false).unwrap();
        assert_eq!(release, fresh);
        assert!(release.ui_schemas.is_none());
        assert!(run(&sources, &old).hit);
        req.quality = Some("high".into());
        assert!(!run(&sources, &req).hit);
    }
}

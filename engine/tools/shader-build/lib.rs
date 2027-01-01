use naga::{
    ResourceBinding, ShaderStage,
    back::hlsl::{
        BindTarget, Options, PipelineOptions, SamplerHeapBindTargets, SamplerIndexBufferKey,
        ShaderModel, Writer,
    },
};
use std::{env, error::Error, fs, path::PathBuf};

mod assets;
pub mod frontend;
pub mod scope;
pub mod stripper;
pub mod synthesize;
pub mod v2;
#[cfg(test)]
mod v2_tests;
pub use assets::ShaderTarget;
pub use v2::{
    PassAuditSummary, ProjectSources, ShaderAuditEntry, ShaderCompileRequestV2,
    SingleShaderBuildResult, build_library_v2, compile_single_shader_v2, is_shader_manifest_v2,
    summarize_shader_audit,
};

pub type Result<T> = std::result::Result<T, Box<dyn Error>>;

const ENGINE_SHADER_DIR: &str = "engine/assets/shaders";

include!(concat!(env!("OUT_DIR"), "/builtin_shaders.rs"));

pub fn compiler_id(target: ShaderTarget) -> String {
    let mut id = env!("FALX_SHADER_BUILD_ID").to_owned();
    if target == ShaderTarget::Dx12 {
        let dxc = compiler();
        let info = fs::metadata(&dxc).ok().map(|m| (m.len(), m.modified().ok()));
        id.push_str(&format!("-{dxc:?}-{info:?}"));
    }
    id
}

fn translate(
    module: &naga::Module,
    info: &naga::valid::ModuleInfo,
    options: &Options,
    stage: ShaderStage,
    entry: &str,
) -> Result<(String, String)> {
    let mut hlsl = String::new();
    let pipeline = PipelineOptions {
        entry_point: Some((stage, entry.to_owned())),
    };
    let reflection = Writer::new(&mut hlsl, options, &pipeline)
        .write(module, info, None)
        .map_err(|e| format!("translating {entry} to HLSL: {e}"))?;
    let translated = reflection
        .entry_point_names
        .into_iter()
        .next()
        .ok_or_else(|| format!("Naga did not emit {entry}"))?
        .map_err(|e| format!("Naga did not emit {entry}: {e:?}"))?;
    Ok((hlsl, translated))
}

fn compiler() -> PathBuf {
    if let Some(path) = env::var_os("FALX_DXC") {
        return path.into();
    }
    if cfg!(windows) {
        let sdk = env::var_os("WindowsSdkDir").map(PathBuf::from).or_else(|| {
            env::var_os("ProgramFiles(x86)").map(|root| PathBuf::from(root).join("Windows Kits/10"))
        });
        if let Some(sdk) = sdk
            && let Ok(versions) = fs::read_dir(sdk.join("bin"))
        {
            let mut paths: Vec<_> = versions
                .flatten()
                .map(|entry| entry.path().join("x64/dxc.exe"))
                .filter(|path| path.is_file())
                .collect();
            paths.sort();
            if let Some(path) = paths.pop() {
                return path;
            }
        }
    }
    PathBuf::from("dxc")
}

#[cfg(test)]
fn workspace_root() -> &'static std::path::Path {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .find(|directory| directory.join(ENGINE_SHADER_DIR).is_dir())
        .expect("Falx workspace contains the built-in shaders")
}

#[cfg(test)]
mod tests {
    use super::*;
    use falx_runtime::fileloader::shader_v2::StageBlobPayload;

    #[test]
    fn internal_texture_check_spirv_contains_stage_and_pipeline_bindings() {
        let built = compile_single_shader_v2(
            workspace_root(),
            &ProjectSources::new(),
            &ShaderCompileRequestV2::default_only("engine/internal/texture-check.shader.toml"),
            ShaderTarget::Vulkan,
        )
        .unwrap();
        let variant = &built.entry.variants[0];
        let fs = variant
            .stages
            .iter()
            .find(|s| s.kind == falx_runtime::fileloader::shader::Stage::Fragment)
            .unwrap();
        let StageBlobPayload::Spirv(words) = &built.blobs[fs.blob_index as usize].payload else {
            panic!("expected Vulkan SPIR-V");
        };
        assert_eq!(words[0], 0x0723_0203);
        assert_eq!(words[1], 0x0001_0000);
        let mut offset = 5;
        let mut entry_point = false;
        let mut bindings = Vec::new();
        while offset < words.len() {
            let instruction = words[offset];
            let count = (instruction >> 16) as usize;
            assert!(count > 0 && offset + count <= words.len());
            match instruction & 0xffff {
                15 => entry_point |= words[offset + 1] == 4,
                71 if count == 4 && words[offset + 2] == 33 => bindings.push(words[offset + 3]),
                _ => {}
            }
            offset += count;
        }
        bindings.sort_unstable();
        assert!(entry_point);
        assert_eq!(bindings, [0, 1, 2]);
    }

    #[test]
    fn internal_primitive_spirv_leaves_clip_y_to_the_vulkan_viewport() {
        let built = compile_single_shader_v2(
            workspace_root(),
            &ProjectSources::new(),
            &ShaderCompileRequestV2::default_only("engine/internal/primitive.shader.toml"),
            ShaderTarget::Vulkan,
        )
        .unwrap();
        let variant = &built.entry.variants[0];
        let vs = variant
            .stages
            .iter()
            .find(|s| s.kind == falx_runtime::fileloader::shader::Stage::Vertex)
            .unwrap();
        let StageBlobPayload::Spirv(words) = &built.blobs[vs.blob_index as usize].payload else {
            panic!("expected Vulkan SPIR-V");
        };
        let mut offset = 5;
        while offset < words.len() {
            let instruction = words[offset];
            assert_ne!(
                instruction & 0xffff,
                127,
                "unexpected SPIR-V OpFNegate in the pass-through vertex shader"
            );
            let count = (instruction >> 16) as usize;
            assert!(count > 0 && offset + count <= words.len());
            offset += count;
        }
    }

    #[test]
    fn internal_shaders_translate_to_hlsl_with_v2_layouts() {
        for manifest in [
            "engine/internal/primitive.shader.toml",
            "engine/internal/texture-check.shader.toml",
        ] {
            let built = compile_single_shader_v2(
                workspace_root(),
                &ProjectSources::new(),
                &ShaderCompileRequestV2::default_only(manifest),
                ShaderTarget::Web,
            )
            .unwrap();
            let variant = &built.entry.variants[0];
            let options = assets::native::dx12_options_v2(&variant.role, &variant.bindings);
            let vs = &variant.stages[0];
            let fs = &variant.stages[1];
            let StageBlobPayload::Wgsl(vs_wgsl) = &built.blobs[vs.blob_index as usize].payload
            else {
                panic!("expected WGSL");
            };
            let StageBlobPayload::Wgsl(fs_wgsl) = &built.blobs[fs.blob_index as usize].payload
            else {
                panic!("expected WGSL");
            };
            let vs_mod = naga::front::wgsl::parse_str(vs_wgsl).unwrap();
            let vs_info = naga::valid::Validator::new(
                naga::valid::ValidationFlags::all(),
                naga::valid::Capabilities::empty(),
            )
            .validate(&vs_mod)
            .unwrap();
            let fs_mod = naga::front::wgsl::parse_str(fs_wgsl).unwrap();
            let fs_info = naga::valid::Validator::new(
                naga::valid::ValidationFlags::all(),
                naga::valid::Capabilities::empty(),
            )
            .validate(&fs_mod)
            .unwrap();
            let (vertex, _) =
                translate(&vs_mod, &vs_info, &options, ShaderStage::Vertex, &vs.entry).unwrap();
            let (fragment, _) =
                translate(&fs_mod, &fs_info, &options, ShaderStage::Fragment, &fs.entry).unwrap();
            if manifest.contains("primitive") {
                assert!(vertex.contains("LOC0") && vertex.contains("LOC1"));
            } else {
                assert!(fragment.contains("register(t0)") && fragment.contains("register(t1)"));
                assert!(
                    fragment.contains("register(t2, space0)")
                        && fragment.contains("register(s0, space0)")
                );
            }
        }
    }
}

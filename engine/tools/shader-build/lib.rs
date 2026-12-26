use falx_runtime::{
    foundation::log,
    rhi::gfx::{BindingKind, Format, PipelineDescription, Shader},
};
use naga::{
    ResourceBinding, ShaderStage,
    back::hlsl::{
        BindTarget, Options, PipelineOptions, SamplerHeapBindTargets, SamplerIndexBufferKey,
        ShaderModel, Writer,
    },
};
use std::{
    env,
    error::Error,
    fs,
    path::{Path, PathBuf},
    process::Command,
};

mod assets;
pub mod frontend;
pub mod scope;
pub mod stripper;
pub mod synthesize;
pub mod v2;
#[cfg(test)]
mod v2_tests;
pub use assets::{ShaderTarget, build_assets, material_defaults, material_request};
pub use v2::{
    PassAuditSummary, ProjectSources, ShaderAuditEntry, ShaderCompileRequestV2,
    SingleShaderBuildResult, build_library_v2, compile_single_shader_v2, is_shader_manifest_v2,
    summarize_shader_audit,
};

pub type Result<T> = std::result::Result<T, Box<dyn Error>>;

const ENGINE_SHADER_DIR: &str = "engine/assets/shaders";

pub fn compiler_id(target: ShaderTarget) -> String {
    let mut id = env!("FALX_SHADER_BUILD_ID").to_owned();
    if target == ShaderTarget::Dx12 {
        let dxc = compiler();
        let info = fs::metadata(&dxc).ok().map(|m| (m.len(), m.modified().ok()));
        id.push_str(&format!("-{dxc:?}-{info:?}"));
    }
    id
}

/// Canonical list of all built-in non-Surface engine system/compute/post/skybox/ui manifests.
pub const BUILTIN_SYSTEM_SHADERS: &[&str] = &[
    "engine/system/deferred-lighting.shader.toml",
    "engine/system/shadow.shader.toml",
    "engine/system/velocity.shader.toml",
    "engine/system/skinning.shader.toml",
    "engine/system/light_tiles.shader.toml",
    "engine/system/skybox.shader.toml",
    "engine/system/post-snapshot.shader.toml",
    "engine/system/post-ao.shader.toml",
    "engine/system/post-atmosphere.shader.toml",
    "engine/system/post-taa.shader.toml",
    "engine/system/post-exposure.shader.toml",
    "engine/system/post-dof.shader.toml",
    "engine/system/post-motion-blur.shader.toml",
    "engine/system/post-bloom.shader.toml",
    "engine/system/post-local-exposure.shader.toml",
    "engine/system/post-color.shader.toml",
    "engine/system/tone-map.shader.toml",
    "engine/system/ui.shader.toml",
];

fn builtin_source_file(stem: &str) -> String {
    let base = format!("{}.wesl", stem.replace('-', "_"));
    match stem {
        "primitive" | "texture-check" | "compute-check" => format!("internal/{base}"),
        "lit" | "unlit" => format!("surface/{base}"),
        "deferred-lighting" | "shadow" | "velocity" | "skinning" | "light_tiles" | "skybox"
        | "tone-map" | "ui" | "post-snapshot" | "post-ao" | "post-atmosphere" | "post-taa"
        | "post-exposure" | "post-dof" | "post-motion-blur" | "post-bloom"
        | "post-local-exposure" | "post-color" => format!("system/{base}"),
        _ => base,
    }
}

fn builtin_source_path(root: &Path, stem: &str) -> PathBuf {
    root.join(ENGINE_SHADER_DIR).join(builtin_source_file(stem))
}

pub fn builtin_wgsl(root: &Path, stem: &str) -> Result<String> {
    assets::builtin_wgsl(root, stem)
}

pub fn compile(root: &Path, output: &Path) -> Result<()> {
    fs::create_dir_all(output)?;
    let dxc = compiler();
    for shader in Shader::ALL {
        let stem = shader.file_stem();
        let path = builtin_source_path(root, stem);
        let wgsl = builtin_wgsl(root, stem)?;
        let description = PipelineDescription::builtin(shader, Format::Rgba8);
        let (module, info) = validated(&wgsl, &path)?;
        let options = options(description, &module)?;
        for (stage, entry, profile, suffix) in [
            (ShaderStage::Vertex, Shader::VERTEX, "vs_6_0", "vs"),
            (ShaderStage::Fragment, Shader::FRAGMENT, "ps_6_0", "ps"),
        ] {
            let source = output.join(format!("{stem}.{suffix}.hlsl"));
            let dxil = output.join(format!("{stem}.{suffix}.dxil"));
            let (hlsl, name) = translate(&module, &info, &options, stage, entry)?;
            fs::write(&source, hlsl)?;
            let compiled = Command::new(&dxc)
                .args(["-T", profile, "-E", &name, "-Fo"])
                .arg(&dxil)
                .arg(&source)
                .output()
                .map_err(|e| {
                    format!(
                        "cannot run DXC at {}: {e}. Install the Windows SDK or set FALX_DXC",
                        dxc.display()
                    )
                })?;
            if !compiled.status.success() {
                return Err(format!(
                    "DXC {stem}/{entry} ({profile}): {}{}",
                    String::from_utf8_lossy(&compiled.stdout),
                    String::from_utf8_lossy(&compiled.stderr)
                )
                .into());
            }
            let bytes = fs::read(&dxil)?;
            if !bytes.starts_with(b"DXBC") || !bytes.windows(4).any(|tag| tag == b"DXIL") {
                return Err(
                    format!("DXC did not produce a DXIL container for {stem}/{entry}").into(),
                );
            }
            log::info!(
                target: "falx::shader_build",
                "Compiled {stem}/{entry} ({profile}) to {} bytes of DXIL",
                bytes.len()
            );
        }
    }
    Ok(())
}

fn validated(wgsl: &str, path: &Path) -> Result<(naga::Module, naga::valid::ModuleInfo)> {
    let module = naga::front::wgsl::parse_str(wgsl)
        .map_err(|e| format!("{}: {}", path.display(), e.emit_to_string(wgsl)))?;
    let info = naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::empty(),
    )
    .validate(&module)
    .map_err(|e| format!("{}: {}", path.display(), e.emit_to_string(wgsl)))?;
    Ok((module, info))
}

fn check_bindings(description: PipelineDescription, module: &naga::Module) -> Result<()> {
    for layout in description.bindings {
        let binding = ResourceBinding {
            group: 0,
            binding: layout.binding,
        };
        let variable = module
            .global_variables
            .iter()
            .map(|(_, value)| value)
            .find(|value| value.binding == Some(binding))
            .ok_or_else(|| {
                format!(
                    "missing WGSL binding @group(0) @binding({})",
                    layout.binding
                )
            })?;
        let valid = matches!(
            (layout.kind, &module.types[variable.ty].inner),
            (
                BindingKind::Texture2D,
                naga::TypeInner::Image {
                    dim: naga::ImageDimension::D2,
                    arrayed: false,
                    class: naga::ImageClass::Sampled {
                        kind: naga::ScalarKind::Float,
                        multi: false
                    },
                }
            ) | (
                BindingKind::Texture3D,
                naga::TypeInner::Image {
                    dim: naga::ImageDimension::D3,
                    arrayed: false,
                    class: naga::ImageClass::Sampled {
                        kind: naga::ScalarKind::Float,
                        multi: false
                    },
                }
            ) | (
                BindingKind::Sampler,
                naga::TypeInner::Sampler { comparison: false }
            )
        );
        if !valid {
            return Err(format!(
                "WGSL binding {} differs from the PSO layout",
                layout.binding
            )
            .into());
        }
    }
    for (_, variable) in module.global_variables.iter() {
        if let Some(binding) = variable.binding
            && (binding.group != 0
                || !description
                    .bindings
                    .iter()
                    .any(|entry| entry.binding == binding.binding))
        {
            return Err(format!(
                "WGSL binding {}:{} is absent from the PSO layout",
                binding.group, binding.binding
            )
            .into());
        }
    }
    Ok(())
}

fn options(description: PipelineDescription, module: &naga::Module) -> Result<Options> {
    check_bindings(description, module)?;
    // wgpu-hal 30.0.1 assigns texture SRVs in bind-group order. Sampler bindings
    // index a buffer after the texture SRVs, and that buffer indexes the sampler heap.
    let mut options = Options {
        shader_model: ShaderModel::V6_0,
        fake_missing_bindings: false,
        sampler_heap_target: SamplerHeapBindTargets {
            standard_samplers: BindTarget::default(),
            comparison_samplers: BindTarget {
                register: 2048,
                ..Default::default()
            },
        },
        ..Default::default()
    };
    let mut next_texture = 0;
    let mut next_sampler = 0;
    for layout in description.bindings {
        let (register, space, restrict_indexing) = match layout.kind {
            BindingKind::Texture2D | BindingKind::Texture3D => {
                let register = next_texture;
                next_texture += 1;
                (register, 0, true)
            }
            BindingKind::Sampler => {
                let register = next_sampler;
                next_sampler += 1;
                (register, 255, false)
            }
        };
        options.binding_map.insert(
            ResourceBinding {
                group: 0,
                binding: layout.binding,
            },
            BindTarget {
                space,
                register,
                restrict_indexing,
                ..Default::default()
            },
        );
    }
    if next_sampler != 0 {
        options.sampler_buffer_binding_map.insert(
            SamplerIndexBufferKey { group: 0 },
            BindTarget {
                register: next_texture,
                ..Default::default()
            },
        );
    }
    Ok(options)
}

pub fn compile_android(root: &Path, output: &Path) -> Result<()> {
    compile_vulkan(root, output, &[Shader::Primitive])
}

pub fn compile_vulkan(root: &Path, output: &Path, shaders: &[Shader]) -> Result<()> {
    fs::create_dir_all(output)?;
    for &shader in shaders {
        let name = shader.file_stem();
        let path = builtin_source_path(root, name);
        let wgsl = builtin_wgsl(root, name)?;
        let description = PipelineDescription::builtin(shader, Format::Rgba8);
        for (stage, entry, suffix) in [
            (ShaderStage::Vertex, Shader::VERTEX, "vs"),
            (ShaderStage::Fragment, Shader::FRAGMENT, "fs"),
        ] {
            let words = spirv(&wgsl, &path, description, stage, entry)?;
            let bytes: Vec<_> = words.iter().flat_map(|word| word.to_le_bytes()).collect();
            fs::write(output.join(format!("{name}.{suffix}.spv")), bytes)?;
            log::info!(
                target: "falx::shader_build",
                "Compiled Vulkan {name}/{entry} to {} SPIR-V words",
                words.len()
            );
        }
    }
    Ok(())
}

fn spirv(
    wgsl: &str,
    path: &Path,
    description: PipelineDescription,
    stage: ShaderStage,
    entry: &str,
) -> Result<Vec<u32>> {
    use naga::back::spv;

    let (module, info) = validated(wgsl, path)?;
    check_bindings(description, &module)?;
    // The Vulkan backend uses consecutive descriptor bindings in layout order.
    let mut bindings = description.bindings.to_vec();
    bindings.sort_unstable_by_key(|entry| entry.binding);
    let binding_map = bindings
        .iter()
        .enumerate()
        .map(|(index, entry)| {
            (
                ResourceBinding {
                    group: 0,
                    binding: entry.binding,
                },
                spv::BindingInfo {
                    descriptor_set: 0,
                    binding: index as u32,
                    binding_array_size: None,
                },
            )
        })
        .collect();
    let options = spv::Options {
        // wgpu-hal uses a negative-height Vulkan viewport to flip Y.
        flags: spv::WriterFlags::empty(),
        fake_missing_bindings: false,
        binding_map,
        ..Default::default()
    };
    let pipeline = spv::PipelineOptions {
        shader_stage: stage,
        entry_point: entry.to_owned(),
    };
    spv::write_vec(&module, &info, &options, Some(&pipeline))
        .map_err(|error| format!("{} {entry} Vulkan SPIR-V: {error}", path.display()).into())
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
fn workspace_root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .find(|directory| directory.join(ENGINE_SHADER_DIR).is_dir())
        .expect("Falx workspace contains the built-in shaders")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reports_invalid_wgsl_with_source_path() {
        let message = validated("fn {", Path::new("broken.wgsl"))
            .unwrap_err()
            .to_string();
        assert!(message.contains("broken.wgsl") && message.contains("error:"));
    }

    #[test]
    fn android_spirv_contains_stage_and_pipeline_bindings() {
        let root = crate::workspace_root();
        let stem = Shader::TextureCheck.file_stem();
        let source = builtin_wgsl(root, stem).unwrap();
        let description = PipelineDescription::builtin(Shader::TextureCheck, Format::Rgba8);
        let words = spirv(
            &source,
            &builtin_source_path(root, stem),
            description,
            ShaderStage::Fragment,
            Shader::FRAGMENT,
        )
        .unwrap();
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
    fn android_spirv_leaves_clip_y_to_the_vulkan_viewport() {
        let root = crate::workspace_root();
        let stem = Shader::Primitive.file_stem();
        let source = builtin_wgsl(root, stem).unwrap();
        let description = PipelineDescription::builtin(Shader::Primitive, Format::Rgba8);
        let words = spirv(
            &source,
            &builtin_source_path(root, stem),
            description,
            ShaderStage::Vertex,
            Shader::VERTEX,
        )
        .unwrap();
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
    fn embedded_shaders_translate_with_explicit_pso_layouts() {
        let root = crate::workspace_root();
        for shader in Shader::ALL {
            let stem = shader.file_stem();
            let wgsl = builtin_wgsl(root, stem).unwrap();
            let (module, info) = validated(&wgsl, &builtin_source_path(root, stem)).unwrap();
            let options =
                options(PipelineDescription::builtin(shader, Format::Rgba8), &module).unwrap();
            let (vertex, _) = translate(
                &module,
                &info,
                &options,
                ShaderStage::Vertex,
                Shader::VERTEX,
            )
            .unwrap();
            let (fragment, _) = translate(
                &module,
                &info,
                &options,
                ShaderStage::Fragment,
                Shader::FRAGMENT,
            )
            .unwrap();
            match shader {
                Shader::Primitive => assert!(vertex.contains("LOC0") && vertex.contains("LOC1")),
                Shader::TextureCheck => {
                    assert!(fragment.contains("register(t0)") && fragment.contains("register(t1)"));
                    assert!(
                        fragment.contains("register(t2, space0)")
                            && fragment.contains("register(s0, space0)")
                    );
                }
            }
        }
    }
}

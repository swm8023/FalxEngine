use super::super::{
    BindTarget, Options, ResourceBinding, SamplerHeapBindTargets, SamplerIndexBufferKey,
    ShaderModel, compiler,
};
use crate::Result;
use falx_runtime::fileloader::{
    shader::{Binding, BindingKind, EffectiveBinding, Stage, effective_layout_groups},
    shader_v2::effective_layout_groups_v2,
};
use std::{
    fs,
    hash::{DefaultHasher, Hash, Hasher},
    path::Path,
    process::Command,
    sync::atomic::{AtomicU64, Ordering},
};

pub(crate) fn dx12_options(role: &str, bindings: &[Binding]) -> Options {
    dx12_options_for_groups(&effective_layout_groups(role, bindings))
}

pub(crate) fn dx12_options_v2(role: &str, bindings: &[Binding]) -> Options {
    dx12_options_for_groups(&effective_layout_groups_v2(role, bindings))
}

fn dx12_options_for_groups(groups: &[Vec<EffectiveBinding>]) -> Options {
    // Keep this in sync with wgpu-hal 30.0.1 dx12/device.rs::create_pipeline_layout.
    // Walk the exact same canonical/effective per-group PipelineLayout sequence that
    // runtime PipelineCache passes to wgpu::Device::create_pipeline_layout.
    // CBV/SRV/UAV each use their own counter across groups. A sampler-bearing
    // group reserves an extra SRV for indexing the shared shader-visible heap.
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
    let (mut cbv, mut srv, mut uav) = (0, 0, 0);
    for (group_idx, group) in groups.iter().enumerate() {
        if group.is_empty() {
            continue;
        }
        let mut sampler = 0;
        for binding in group {
            let is_sampler = matches!(
                binding.kind,
                BindingKind::Sampler | BindingKind::ComparisonSampler
            );
            let counter = match binding.kind {
                BindingKind::Uniform => &mut cbv,
                BindingKind::Storage { read_only: false } => &mut uav,
                BindingKind::Storage { read_only: true }
                | BindingKind::Texture2D
                | BindingKind::Texture2DArray
                | BindingKind::Texture3D
                | BindingKind::TextureCube
                | BindingKind::DepthTexture2D => &mut srv,
                BindingKind::Sampler | BindingKind::ComparisonSampler => &mut sampler,
            };
            options.binding_map.insert(
                ResourceBinding {
                    group: group_idx as u32,
                    binding: binding.binding,
                },
                BindTarget {
                    register: *counter,
                    space: if is_sampler { 255 } else { 0 },
                    restrict_indexing: !is_sampler,
                    ..Default::default()
                },
            );
            *counter += 1;
        }
        if sampler != 0 {
            options.sampler_buffer_binding_map.insert(
                SamplerIndexBufferKey {
                    group: group_idx as u32,
                },
                BindTarget {
                    register: srv,
                    ..Default::default()
                },
            );
            srv += 1;
        }
    }
    options
}

pub(crate) fn spirv_options(role: &str, bindings: &[Binding]) -> naga::back::spv::Options<'static> {
    spirv_options_for_groups(&effective_layout_groups(role, bindings))
}

pub(crate) fn spirv_options_v2(role: &str, bindings: &[Binding]) -> naga::back::spv::Options<'static> {
    spirv_options_for_groups(&effective_layout_groups_v2(role, bindings))
}

fn spirv_options_for_groups(groups: &[Vec<EffectiveBinding>]) -> naga::back::spv::Options<'static> {
    use naga::back::spv;
    let mut binding_map = spv::BindingMap::default();
    for (group_idx, group) in groups.iter().enumerate() {
        for (index, binding) in group.iter().enumerate() {
            binding_map.insert(
                ResourceBinding {
                    group: group_idx as u32,
                    binding: binding.binding,
                },
                spv::BindingInfo {
                    descriptor_set: group_idx as u32,
                    binding: index as u32,
                    binding_array_size: None,
                },
            );
        }
    }
    spv::Options {
        // wgpu-hal's Vulkan viewport handles the Y flip.
        flags: spv::WriterFlags::empty(),
        fake_missing_bindings: false,
        binding_map,
        ..Default::default()
    }
}

pub(crate) fn compile_dxil(
    root: &Path,
    path: &str,
    hlsl: &str,
    entry: &str,
    kind: Stage,
) -> Result<Vec<u8>> {
    let dxc = compiler();
    let profile = match kind {
        Stage::Vertex => "vs_6_0",
        Stage::Fragment => "ps_6_0",
        Stage::Compute => "cs_6_0",
    };
    let compiler_meta = dxc
        .metadata()
        .ok()
        .map(|metadata| (metadata.len(), metadata.modified().ok()));
    let mut key = DefaultHasher::new();
    (
        "Falx DXIL ABI 1",
        &dxc,
        &compiler_meta,
        hlsl,
        profile,
        entry,
    )
        .hash(&mut key);
    let cache = root.join("target/falx-shaders/dxil");
    fs::create_dir_all(&cache)?;
    let artifact = cache.join(format!("{:016x}.cache", key.finish()));
    let input = format!("{dxc:?}\n{compiler_meta:?}\n{profile}\n{entry}\n{hlsl}");
    if let Ok(bytes) = fs::read(&artifact)
        && let Some(dxil) = bytes.strip_prefix(input.as_bytes())
        && is_dxil(dxil)
    {
        return Ok(dxil.to_vec());
    }
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let nonce = NEXT.fetch_add(1, Ordering::Relaxed);
    let work = cache.join(format!("{}-{nonce}", std::process::id()));
    fs::create_dir_all(&work)?;
    let source = work.join("shader.hlsl");
    let output = work.join("shader.dxil");
    let incoming = work.join("artifact.cache");
    let result = (|| {
        fs::write(&source, hlsl)?;
        let compiled = Command::new(&dxc)
            .args(["-T", profile, "-E", entry, "-Fo"])
            .arg(&output)
            .arg(&source)
            .output()
            .map_err(|error| format!("{path}: cannot run DXC at {}: {error}", dxc.display()))?;
        if !compiled.status.success() {
            return Err(format!(
                "{path}: DXC {entry} ({profile}): {}{}",
                String::from_utf8_lossy(&compiled.stdout),
                String::from_utf8_lossy(&compiled.stderr)
            )
            .into());
        }
        let bytes = fs::read(&output)?;
        if !is_dxil(&bytes) {
            return Err(format!("{path}: DXC did not produce a container for {entry}").into());
        }
        let mut cache_bytes = input.into_bytes();
        cache_bytes.extend_from_slice(&bytes);
        fs::write(&incoming, cache_bytes)?;
        // A concurrent export may already have published the identical result.
        if let Err(error) = fs::rename(&incoming, &artifact)
            && !artifact.is_file()
        {
            return Err(error.into());
        }
        Ok(bytes)
    })();
    for file in [&source, &output, &incoming] {
        let _ = fs::remove_file(file);
    }
    let _ = fs::remove_dir(work);
    result
}

pub(super) fn is_dxil(bytes: &[u8]) -> bool {
    bytes.starts_with(b"DXBC") && bytes.windows(4).any(|tag| tag == b"DXIL")
}

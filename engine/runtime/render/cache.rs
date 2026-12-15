use crate::fileloader::{
    cooked::{
        AlphaMode, CookedPixelFormat, CookedTextureDimension, FilterMode, IblAsset, MaterialAsset,
        MeshAsset, SamplerConfig, SubMesh, TextureAssetRef, WrapMode,
    },
    uid::{AssetUid, builtin_uids},
};
use crate::foundation::{Error, Result};
use crate::rhi::{gfx, gpu};
use crate::scene::{AssetHandle, AssetStore};
use std::collections::HashMap;
#[path = "material_maps.rs"]
mod material_maps;

// Match the ownership of the underlying RHI buffer handles.
#[cfg(target_arch = "wasm32")]
pub(crate) type SharedGpuMesh = std::rc::Rc<GpuMesh>;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) type SharedGpuMesh = std::sync::Arc<GpuMesh>;

#[derive(Clone)]
pub struct GpuMesh {
    pub(crate) weights: Option<(gfx::Buffer, usize, u64)>,
    pub version: u64,
    pub vertex_buffer: gfx::Buffer,
    pub vertex_bytes: u64,
    pub index_buffer: gfx::Buffer,
    pub index_bytes: u64,
    pub submeshes: Vec<SubMesh>,
    pub aabb_min: [f32; 3],
    pub aabb_max: [f32; 3],
}

pub struct GpuTexture {
    map_mip: Option<(CookedPixelFormat, crate::fileloader::cooked::TextureMip)>,
    pub version: u64,
    pub texture: gfx::Texture,
    pub view: gfx::TextureView,
    pub sampler: gfx::Sampler,
    pub format: gfx::Format,
}

pub struct GpuIbl {
    pub version: u64,
    pub skybox_view: gfx::TextureView,
    pub irradiance_view: gfx::TextureView,
    pub prefilter_view: gfx::TextureView,
    pub prefilter_max_mip: f32,
    pub brdf_lut_view: gfx::TextureView,
    pub sampler: gfx::Sampler,
    _textures: Vec<gfx::Texture>,
}

pub struct GpuMaterial {
    map_versions: material_maps::Versions,
    pub map_buffer: gfx::Buffer,
    pub version: u64,
    pub uniform_buffer: gfx::Buffer,
    pub shader_uid: AssetUid,
    pub use_base_color_texture: bool,
    pub alpha_mode: AlphaMode,
    pub double_sided: bool,
    pub base_color_tex: Option<AssetUid>,
    pub normal_tex: Option<AssetUid>,
    pub mr_tex: Option<AssetUid>,
    pub occlusion_tex: Option<AssetUid>,
    pub emissive_tex: Option<AssetUid>,
    pub detail_tex: Option<AssetUid>,
    pub transmissive: bool,
}

pub struct FallbackGpuResources {
    empty_maps: gfx::Buffer,
    pub white_view: gfx::TextureView,
    pub flat_normal_view: gfx::TextureView,
    pub black_view: gfx::TextureView,
    pub neutral_cube_view: gfx::TextureView,
    pub linear_sampler: gfx::Sampler,
    pub clamp_sampler: gfx::Sampler,
    pub shadow_sampler: gfx::Sampler,
    _textures: Vec<gfx::Texture>,
}

/// Persistent GPU resource cache keyed by indirect handle `AssetUid` + monotonic asset version.
/// Hot-swapping an asset inside `AssetStore` automatically updates the cached GPU object on the
/// next draw without dirtying any scene entity or `RenderProxy`.
#[derive(Default)]
pub struct GpuResourceCache {
    pub(crate) skinning: super::skinning::SkinCache,
    device_id: Option<gfx::DeviceId>,
    meshes: HashMap<AssetUid, SharedGpuMesh>,
    textures: HashMap<AssetUid, GpuTexture>,
    ibls: HashMap<AssetUid, GpuIbl>,
    materials: HashMap<AssetUid, GpuMaterial>,
    fallbacks: Option<FallbackGpuResources>,
    pub release_cpu_textures_after_upload: bool,
}

impl GpuResourceCache {
    pub fn ensure_device(&mut self, device: &dyn gpu::Device) -> Result<()> {
        if self.device_id != Some(device.id()) {
            self.meshes.clear();
            self.skinning = Default::default();
            self.textures.clear();
            self.ibls.clear();
            self.materials.clear();
            self.fallbacks = Some(create_fallbacks(device)?);
            self.device_id = Some(device.id());
        }
        Ok(())
    }

    pub fn fallbacks(&self) -> &FallbackGpuResources {
        self.fallbacks.as_ref().expect("ensure_device called")
    }

    pub fn mesh(
        &mut self,
        device: &dyn gpu::Device,
        store: &AssetStore,
        handle: AssetHandle<MeshAsset>,
    ) -> Result<&GpuMesh> {
        self.shared_mesh(device, store, handle).map(AsRef::as_ref)
    }

    /// Returns the GPU mesh if its `MeshAsset` is resident in `AssetStore`, or `Ok(None)`
    /// while the mesh is still streaming in asynchronously (no fallback cube upload).
    pub(crate) fn try_shared_mesh(
        &mut self,
        device: &dyn gpu::Device,
        store: &AssetStore,
        handle: AssetHandle<MeshAsset>,
    ) -> Result<Option<&SharedGpuMesh>> {
        let Some((ver, asset)) = store.get_mesh(handle) else {
            return Ok(None);
        };
        let uid = handle.uid;
        let needs_upload = self.meshes.get(&uid).is_none_or(|g| g.version != ver);
        if needs_upload {
            let gpu_mesh = upload_mesh(device, ver, &asset)?;
            self.meshes.insert(uid, SharedGpuMesh::new(gpu_mesh));
        }
        Ok(self.meshes.get(&uid))
    }

    pub(crate) fn shared_mesh(
        &mut self,
        device: &dyn gpu::Device,
        store: &AssetStore,
        handle: AssetHandle<MeshAsset>,
    ) -> Result<&SharedGpuMesh> {
        let (uid, ver, asset) = match store.get_mesh(handle) {
            Some((v, a)) => (handle.uid, v, a),
            None => {
                let fb = store.mesh_handle(builtin_uids::cube_mesh());
                let (v, a) = store
                    .get_mesh(fb)
                    .ok_or_else(|| Error("missing fallback cube mesh".into()))?;
                (fb.uid, v, a)
            }
        };
        let needs_upload = self.meshes.get(&uid).is_none_or(|g| g.version != ver);
        if needs_upload {
            let gpu_mesh = upload_mesh(device, ver, &asset)?;
            self.meshes.insert(uid, SharedGpuMesh::new(gpu_mesh));
        }
        Ok(&self.meshes[&uid])
    }

    pub fn texture_by_uid(
        &mut self,
        device: &dyn gpu::Device,
        store: &AssetStore,
        uid: AssetUid,
    ) -> Result<Option<&GpuTexture>> {
        let Some(ver) = store.texture_version(uid) else {
            return Ok(None);
        };
        let needs_upload = self.textures.get(&uid).is_none_or(|g| g.version != ver);
        if needs_upload {
            let Some((cur_ver, asset)) = store.get_texture_by_uid(uid) else {
                return Ok(self.textures.get(&uid));
            };
            let mut gpu_tex = upload_texture(device, cur_ver, &asset.as_borrowed())?;
            if self.release_cpu_textures_after_upload {
                gpu_tex.map_mip = material_maps::mip(&asset.as_borrowed());
            }
            self.textures.insert(uid, gpu_tex);
            if self.release_cpu_textures_after_upload {
                store.release_texture_payload(uid, cur_ver);
            }
        }
        Ok(self.textures.get(&uid))
    }

    /// Uploads a borrowed decoded texture directly to the GPU without storing a CPU copy in `AssetStore`.
    pub fn upload_texture_ref(
        &mut self,
        device: &dyn gpu::Device,
        uid: AssetUid,
        version: u64,
        asset: &TextureAssetRef<'_>,
    ) -> Result<()> {
        self.ensure_device(device)?;
        let mut gpu_tex = upload_texture(device, version, asset)?;
        gpu_tex.map_mip = material_maps::mip(asset);
        self.textures.insert(uid, gpu_tex);
        Ok(())
    }

    pub fn ibl(
        &mut self,
        device: &dyn gpu::Device,
        store: &AssetStore,
        handle: AssetHandle<IblAsset>,
    ) -> Result<Option<&GpuIbl>> {
        let Some(ver) = store.ibl_version(handle) else {
            return Ok(None);
        };
        let uid = handle.uid;
        let needs_upload = self.ibls.get(&uid).is_none_or(|g| g.version != ver);
        if needs_upload {
            let Some((cur_ver, asset)) = store.get_ibl(handle) else {
                return Ok(self.ibls.get(&uid));
            };
            let gpu_ibl = upload_ibl(device, cur_ver, &asset)?;
            self.ibls.insert(uid, gpu_ibl);
            if self.release_cpu_textures_after_upload {
                store.release_ibl_payload(uid, cur_ver);
            }
        }
        Ok(self.ibls.get(&uid))
    }

    pub fn material(
        &mut self,
        device: &dyn gpu::Device,
        store: &AssetStore,
        uid: AssetUid,
    ) -> Result<&GpuMaterial> {
        let (resolved_uid, ver, asset) = match store.get_material_by_uid(uid) {
            Some((v, a)) => (uid, v, a),
            None => {
                let def = builtin_uids::default_material();
                let (v, a) = store
                    .get_material_by_uid(def)
                    .ok_or_else(|| Error("missing default material".into()))?;
                (def, v, a)
            }
        };
        let versions = material_maps::versions(store, &asset);
        let needs_upload = self
            .materials
            .get(&resolved_uid)
            .is_none_or(|g| g.version != ver || g.map_versions != versions);
        if needs_upload {
            let buffer = if let Some(existing) = self
                .materials
                .get(&resolved_uid)
                .filter(|m| m.map_versions == versions)
            {
                existing.map_buffer.clone()
            } else {
                let pixels = material_maps::pack(self, store, &versions);
                if pixels.is_empty() {
                    self.fallbacks().empty_maps.clone()
                } else {
                    let b = device.buffer(
                        pixels.len() as u64,
                        gpu::BufferUsage::STORAGE | gpu::BufferUsage::COPY_DST,
                    )?;
                    device.upload_buffer(&b, 0, &pixels)?;
                    b
                }
            };
            let gpu_mat = upload_material(device, ver, &asset, versions, buffer)?;
            self.materials.insert(resolved_uid, gpu_mat);
        }
        Ok(&self.materials[&resolved_uid])
    }
}

fn create_fallbacks(device: &dyn gpu::Device) -> Result<FallbackGpuResources> {
    let make_2d = |rgba: [u8; 4], fmt: gfx::Format| -> Result<(gfx::Texture, gfx::TextureView)> {
        let tex = device.texture(gpu::TextureDesc {
            size: [1, 1, 1],
            dimension: gfx::Dimension::D2,
            format: fmt,
            usage: gpu::TextureUsage::SAMPLED | gpu::TextureUsage::COPY_DST,
            mip_levels: 1,
            samples: 1,
        })?;
        device.upload_texture(&tex, &rgba)?;
        let view = device.view(&tex)?;
        Ok((tex, view))
    };
    let (white_t, white_view) = make_2d([255, 255, 255, 255], gfx::Format::Rgba8Srgb)?;
    let (norm_t, flat_normal_view) = make_2d([128, 128, 255, 255], gfx::Format::Rgba8)?;
    let (black_t, black_view) = make_2d([0, 0, 0, 255], gfx::Format::Rgba8)?;

    let cube_tex = device.texture(gpu::TextureDesc {
        size: [1, 1, 6],
        dimension: gfx::Dimension::Cube,
        format: gfx::Format::Rgba16Float,
        usage: gpu::TextureUsage::SAMPLED | gpu::TextureUsage::COPY_DST,
        mip_levels: 1,
        samples: 1,
    })?;
    let zero_f16 = [0_u8; 8];
    for layer in 0..6 {
        device.upload_texture_mip(&cube_tex, 0, layer, 1, 1, &zero_f16)?;
    }
    let neutral_cube_view = device.view_as(
        &cube_tex,
        gpu::ViewDesc {
            dimension: Some(gpu::ViewDimension::Cube),
            layer_count: Some(6),
            ..Default::default()
        },
    )?;

    let linear_sampler = device.sampler_with(gfx::SamplerDesc::default())?;
    let clamp_sampler = device.sampler_with(gfx::SamplerDesc {
        address_u: gfx::AddressMode::ClampToEdge,
        address_v: gfx::AddressMode::ClampToEdge,
        address_w: gfx::AddressMode::ClampToEdge,
        mag_filter: gfx::FilterMode::Linear,
        min_filter: gfx::FilterMode::Linear,
        mipmap_filter: gfx::FilterMode::Linear,
        anisotropy: 1,
        compare: None,
    })?;
    let shadow_sampler = device.sampler_with(gfx::SamplerDesc {
        address_u: gfx::AddressMode::ClampToEdge,
        address_v: gfx::AddressMode::ClampToEdge,
        address_w: gfx::AddressMode::ClampToEdge,
        mag_filter: gfx::FilterMode::Linear,
        min_filter: gfx::FilterMode::Linear,
        mipmap_filter: gfx::FilterMode::Nearest,
        anisotropy: 1,
        compare: Some(gfx::DepthCompare::LessEqual),
    })?;

    Ok(FallbackGpuResources {
        empty_maps: device.buffer(
            material_maps::HEADER_BYTES as u64,
            gpu::BufferUsage::STORAGE | gpu::BufferUsage::COPY_DST,
        )?,
        white_view,
        flat_normal_view,
        black_view,
        neutral_cube_view,
        linear_sampler,
        clamp_sampler,
        shadow_sampler,
        _textures: vec![white_t, norm_t, black_t, cube_tex],
    })
}

fn upload_mesh(device: &dyn gpu::Device, version: u64, asset: &MeshAsset) -> Result<GpuMesh> {
    let mut vbytes =
        Vec::with_capacity(asset.vertices.len() * crate::fileloader::cooked::MeshVertex::STRIDE);
    for v in &asset.vertices {
        v.write_bytes(&mut vbytes);
    }
    let ibytes: Vec<u8> = asset.indices.iter().flat_map(|i| i.to_le_bytes()).collect();
    let mut usage = gpu::BufferUsage::VERTEX | gpu::BufferUsage::COPY_DST;
    let mut weights = None;
    if let Some(binding) = asset.binding.as_deref().filter(|v| !v.weights.is_empty()) {
        usage |= gpu::BufferUsage::STORAGE;
        let mut bytes = Vec::with_capacity(binding.weights.len() * 32);
        let mut limit = 0;
        for w in &binding.weights {
            for j in w.joints {
                limit = limit.max(j as usize);
                bytes.extend(j.to_le_bytes());
            }
            for x in w.weights {
                bytes.extend(x.to_le_bytes());
            }
        }
        let buffer = device.buffer(
            bytes.len() as u64,
            gpu::BufferUsage::STORAGE | gpu::BufferUsage::COPY_DST,
        )?;
        device.upload_buffer(&buffer, 0, &bytes)?;
        weights = Some((buffer, limit, bytes.len() as u64));
    }
    let vertex_buffer = device.buffer(vbytes.len() as u64, usage)?;
    device.upload_buffer(&vertex_buffer, 0, &vbytes)?;
    let index_buffer = device.buffer(
        ibytes.len() as u64,
        gpu::BufferUsage::INDEX | gpu::BufferUsage::COPY_DST,
    )?;
    device.upload_buffer(&index_buffer, 0, &ibytes)?;
    Ok(GpuMesh {
        weights,
        version,
        vertex_buffer,
        vertex_bytes: vbytes.len() as u64,
        index_buffer,
        index_bytes: ibytes.len() as u64,
        submeshes: asset.submeshes.clone(),
        aabb_min: asset.aabb_min,
        aabb_max: asset.aabb_max,
    })
}

fn upload_texture(
    device: &dyn gpu::Device,
    version: u64,
    asset: &TextureAssetRef<'_>,
) -> Result<GpuTexture> {
    let caps = device.capabilities();
    let requested_fmt = gfx::Format::from_cooked(asset.format);
    let can_use_native = if asset.format.is_bc() {
        caps.compressed_bc
            && device.supports_texture(
                requested_fmt,
                gpu::TextureUsage::SAMPLED | gpu::TextureUsage::COPY_DST,
            )
    } else if asset.format.is_astc() {
        caps.compressed_astc
            && device.supports_texture(
                requested_fmt,
                gpu::TextureUsage::SAMPLED | gpu::TextureUsage::COPY_DST,
            )
    } else {
        true
    };

    let (actual_fmt, needs_decode) = if can_use_native {
        (requested_fmt, false)
    } else {
        let fb = if asset.format.is_srgb() {
            gfx::Format::Rgba8Srgb
        } else {
            gfx::Format::Rgba8
        };
        (fb, true)
    };

    let dim = match asset.dimension {
        CookedTextureDimension::D2 => gfx::Dimension::D2,
        CookedTextureDimension::Cube => gfx::Dimension::Cube,
    };
    let (bw, bh) = actual_fmt.block_dimensions();
    // WebGPU requires compressed texture base dimensions to be multiples of block size.
    let valid_compressed_extents = !needs_decode
        && (bw == 1 || (asset.width.is_multiple_of(bw) && asset.height.is_multiple_of(bh)));
    let (upload_fmt, decode_fallback) = if !needs_decode && !valid_compressed_extents {
        let fb = if asset.format.is_srgb() {
            gfx::Format::Rgba8Srgb
        } else {
            gfx::Format::Rgba8
        };
        (fb, true)
    } else {
        (actual_fmt, needs_decode)
    };

    let texture = device.texture(gpu::TextureDesc {
        size: [asset.width, asset.height, asset.layers],
        dimension: dim,
        format: upload_fmt,
        usage: gpu::TextureUsage::SAMPLED | gpu::TextureUsage::COPY_DST,
        mip_levels: asset.mips.len() as u32,
        samples: 1,
    })?;

    for (mip_idx, mip) in asset.mips.iter().enumerate() {
        let per_layer_src = asset.format.layer_byte_len(mip.width, mip.height)?;
        for layer in 0..asset.layers {
            let start = layer as usize * per_layer_src;
            let slice = &mip.data[start..start + per_layer_src];
            if decode_fallback {
                let decoded =
                    decode_compressed_fallback(slice, mip.width, mip.height, asset.format);
                device.upload_texture_mip(
                    &texture,
                    mip_idx as u32,
                    layer,
                    mip.width,
                    mip.height,
                    &decoded,
                )?;
            } else {
                device.upload_texture_mip(
                    &texture,
                    mip_idx as u32,
                    layer,
                    mip.width,
                    mip.height,
                    slice,
                )?;
            }
        }
    }

    let view = device.view_as(
        &texture,
        gpu::ViewDesc {
            dimension: Some(match asset.dimension {
                CookedTextureDimension::D2 => gpu::ViewDimension::D2,
                CookedTextureDimension::Cube => gpu::ViewDimension::Cube,
            }),
            layer_count: Some(asset.layers),
            ..Default::default()
        },
    )?;
    let sampler = device.sampler_with(sampler_desc_from(asset.sampler))?;

    Ok(GpuTexture {
        map_mip: None,
        version,
        texture,
        view,
        sampler,
        format: upload_fmt,
    })
}

fn upload_ibl(device: &dyn gpu::Device, version: u64, asset: &IblAsset) -> Result<GpuIbl> {
    let sky = upload_texture(device, version, &asset.skybox.as_borrowed())?;
    let irr = upload_texture(device, version, &asset.irradiance.as_borrowed())?;
    let pre = upload_texture(device, version, &asset.prefilter.as_borrowed())?;
    let lut = upload_texture(device, version, &asset.brdf_lut.as_borrowed())?;
    let sampler = device.sampler_with(gfx::SamplerDesc {
        address_u: gfx::AddressMode::ClampToEdge,
        address_v: gfx::AddressMode::ClampToEdge,
        address_w: gfx::AddressMode::ClampToEdge,
        mag_filter: gfx::FilterMode::Linear,
        min_filter: gfx::FilterMode::Linear,
        mipmap_filter: gfx::FilterMode::Linear,
        anisotropy: 1,
        compare: None,
    })?;
    Ok(GpuIbl {
        version,
        skybox_view: sky.view,
        irradiance_view: irr.view,
        prefilter_view: pre.view,
        prefilter_max_mip: asset.prefilter.mips.len().saturating_sub(1) as f32,
        brdf_lut_view: lut.view,
        sampler,
        _textures: vec![sky.texture, irr.texture, pre.texture, lut.texture],
    })
}

fn material_flags(asset: &MaterialAsset) -> u32 {
    let mut flags = 0_u32;
    if asset.base_color_texture.is_some() {
        flags |= 1 << 0;
    }
    if asset.normal_texture.is_some() {
        flags |= 1 << 1;
    }
    if asset.metallic_roughness_texture.is_some() {
        flags |= 1 << 2;
    }
    if asset.occlusion_texture.is_some() {
        flags |= 1 << 3;
    }
    if asset.emissive_texture.is_some() {
        flags |= 1 << 4;
    }
    // Keep the original 64-byte prefix for project shaders. New surface
    // controls occupy the old padding and one trailing UV transform.
    if asset.alpha_mode == AlphaMode::Blend {
        flags |= 1 << 5;
    }
    if asset.alpha_mode == AlphaMode::Additive {
        flags |= 1 << 6;
    }
    if asset.double_sided {
        flags |= 1 << 7;
    }
    // The clipped reflection depth pass covers opaque and cutout materials.
    if asset.alpha_mode == AlphaMode::Mask {
        flags |= 1 << 8;
    }
    // Both slots use the same UV transform and sampler. A packed ORM needs
    // just one fetch, while independent AO and MR maps keep separate reads.
    if asset.occlusion_texture.is_some()
        && asset.occlusion_texture == asset.metallic_roughness_texture
        && asset.pbr.as_ref().is_none_or(|p| {
            use crate::fileloader::pbr::MapSlot;
            p.maps.get(&MapSlot::Occlusion) == p.maps.get(&MapSlot::MetalRough)
        })
    {
        flags |= 1 << 9;
    }
    if let Some(p) = &asset.pbr {
        flags |= 1 << 10;
        if p.unlit {
            flags |= 1 << 11;
        }
        for (slot, m) in &p.maps {
            if m.texture.is_some() {
                flags |= 1 << (*slot as u32 + 7);
            }
        }
    }
    flags
}

fn upload_material(
    device: &dyn gpu::Device,
    version: u64,
    asset: &MaterialAsset,
    map_versions: material_maps::Versions,
    map_buffer: gfx::Buffer,
) -> Result<GpuMaterial> {
    let flags = material_flags(asset);
    let mut bytes = Vec::with_capacity(816);
    let transmission = asset
        .pbr
        .as_deref()
        .filter(|p| !p.unlit && p.transmission > 0.);
    let transmissive =
        transmission.is_some() || asset.transmission.is_some_and(|layer| layer.amount > 0.);
    for f in asset.base_color {
        bytes.extend_from_slice(&f.to_le_bytes());
    }
    for f in [
        asset.emissive_factor[0],
        asset.emissive_factor[1],
        asset.emissive_factor[2],
        asset.clearcoat,
    ] {
        bytes.extend_from_slice(&f.to_le_bytes());
    }
    for f in [
        asset.metallic,
        asset.roughness,
        asset.normal_scale,
        asset.occlusion_strength,
        asset.alpha_cutoff,
    ] {
        bytes.extend_from_slice(&f.to_le_bytes());
    }
    bytes.extend_from_slice(&flags.to_le_bytes());
    for f in [asset.sheen, asset.translucency]
        .into_iter()
        .chain(asset.uv_transform)
    {
        bytes.extend_from_slice(&f.to_le_bytes());
    }
    let atlas = asset.emissive_animation;
    for f in [
        asset.coat_roughness,
        atlas.map_or(1., |a| a.columns as f32),
        atlas.map_or(1., |a| a.rows as f32),
        atlas.map_or(0., |a| a.fps),
    ] {
        bytes.extend_from_slice(&f.to_le_bytes());
    }
    for f in asset.detail.map_or([0.; 4], |layer| layer.parameters()) {
        bytes.extend_from_slice(&f.to_le_bytes());
    }
    let mut optics = asset
        .transmission
        .map_or([0.; 4], |layer| layer.parameters());
    let mut lens = asset
        .transmission
        .map_or([0.; 4], |t| [t.lens_radius, t.dispersion, 0., 0.]);
    if let Some(p) = transmission {
        let eta = if p.ior == 0. { 10000. } else { p.ior };
        optics = [
            p.transmission,
            eta,
            p.thickness,
            p.attenuation_distance.unwrap_or(1e20),
        ];
        lens = [0., (eta - 1.) * p.dispersion * 0.05, 0., 0.];
    }
    for f in optics.into_iter().chain(lens) {
        bytes.extend_from_slice(&f.to_le_bytes());
    }
    debug_assert_eq!(bytes.len(), 144);
    material_maps::uniform(&mut bytes, asset);
    debug_assert_eq!(bytes.len(), 816);

    let uniform_buffer = device.buffer(
        bytes.len() as u64,
        gpu::BufferUsage::UNIFORM | gpu::BufferUsage::COPY_DST,
    )?;
    device.upload_buffer(&uniform_buffer, 0, &bytes)?;

    Ok(GpuMaterial {
        map_versions,
        map_buffer,
        version,
        uniform_buffer,
        shader_uid: asset.shader,
        use_base_color_texture: asset.base_color_texture.is_some(),
        alpha_mode: if transmissive {
            AlphaMode::Blend
        } else {
            asset.alpha_mode
        },
        double_sided: asset.double_sided,
        base_color_tex: asset.base_color_texture,
        normal_tex: asset.normal_texture,
        mr_tex: asset.metallic_roughness_texture,
        occlusion_tex: asset.occlusion_texture,
        emissive_tex: asset.emissive_texture,
        detail_tex: asset.detail.map(|layer| layer.texture),
        transmissive,
    })
}

fn sampler_desc_from(cfg: SamplerConfig) -> gfx::SamplerDesc {
    let wrap = |m: WrapMode| match m {
        WrapMode::Repeat => gfx::AddressMode::Repeat,
        WrapMode::ClampToEdge => gfx::AddressMode::ClampToEdge,
        WrapMode::MirrorRepeat => gfx::AddressMode::MirrorRepeat,
    };
    let filt = |f: FilterMode| match f {
        FilterMode::Nearest => gfx::FilterMode::Nearest,
        FilterMode::Linear => gfx::FilterMode::Linear,
    };
    gfx::SamplerDesc {
        address_u: wrap(cfg.wrap_u),
        address_v: wrap(cfg.wrap_v),
        address_w: gfx::AddressMode::ClampToEdge,
        mag_filter: filt(cfg.mag_filter),
        min_filter: filt(cfg.min_filter),
        mipmap_filter: filt(cfg.mip_filter),
        // Preserve surface detail at grazing angles without changing nearest
        // filtering, atlas point sampling, shadow samplers or screen passes.
        anisotropy: if [cfg.mag_filter, cfg.min_filter, cfg.mip_filter]
            .iter()
            .all(|f| *f == FilterMode::Linear)
        {
            if cfg!(target_os = "android") { 4 } else { 8 }
        } else {
            1
        },
        compare: None,
    }
}

/// Lightweight runtime software fallback decoder when a GPU adapter lacks BC or ASTC hardware support.
fn decode_compressed_fallback(
    data: &[u8],
    width: u32,
    height: u32,
    format: CookedPixelFormat,
) -> Vec<u8> {
    match format {
        CookedPixelFormat::Bc1RgbaUnorm | CookedPixelFormat::Bc1RgbaUnormSrgb => {
            decode_4x4(data, width, height, 8, decode_bc1)
        }
        CookedPixelFormat::Bc3RgbaUnorm | CookedPixelFormat::Bc3RgbaUnormSrgb => {
            decode_4x4(data, width, height, 16, |src| {
                let a = decode_bc4(&src[0..8]);
                let mut c = decode_bc1(&src[8..16]);
                for i in 0..16 {
                    c[i][3] = a[i];
                }
                c
            })
        }
        CookedPixelFormat::Bc4RUnorm => decode_4x4(data, width, height, 8, |src| {
            let r = decode_bc4(src);
            std::array::from_fn(|i| [r[i], r[i], r[i], 255])
        }),
        CookedPixelFormat::Bc5RgUnorm => decode_4x4(data, width, height, 16, |src| {
            let r = decode_bc4(&src[0..8]);
            let g = decode_bc4(&src[8..16]);
            std::array::from_fn(|i| {
                let nx = r[i] as f32 / 255.0 * 2.0 - 1.0;
                let ny = g[i] as f32 / 255.0 * 2.0 - 1.0;
                let nz = (1.0 - nx * nx - ny * ny).max(0.0).sqrt();
                [r[i], g[i], ((nz * 0.5 + 0.5) * 255.0).round() as u8, 255]
            })
        }),
        CookedPixelFormat::Bc7RgbaUnorm | CookedPixelFormat::Bc7RgbaUnormSrgb => {
            decode_4x4(data, width, height, 16, decode_bc7_mode6)
        }
        CookedPixelFormat::Astc4x4Unorm | CookedPixelFormat::Astc4x4UnormSrgb => {
            decode_astc(data, width, height, 4, 4)
        }
        CookedPixelFormat::Astc6x6Unorm | CookedPixelFormat::Astc6x6UnormSrgb => {
            decode_astc(data, width, height, 6, 6)
        }
        _ => data.to_vec(),
    }
}

fn decode_4x4(
    data: &[u8],
    width: u32,
    height: u32,
    block_bytes: usize,
    mut f: impl FnMut(&[u8]) -> [[u8; 4]; 16],
) -> Vec<u8> {
    let bx = width.div_ceil(4) as usize;
    let by = height.div_ceil(4) as usize;
    let mut out = vec![0_u8; width as usize * height as usize * 4];
    for ty in 0..by {
        for tx in 0..bx {
            let off = (ty * bx + tx) * block_bytes;
            let blk = f(&data[off..off + block_bytes]);
            for py in 0..4 {
                let dy = ty * 4 + py;
                if dy >= height as usize {
                    continue;
                }
                for px in 0..4 {
                    let dx = tx * 4 + px;
                    if dx >= width as usize {
                        continue;
                    }
                    let dst = (dy * width as usize + dx) * 4;
                    out[dst..dst + 4].copy_from_slice(&blk[py * 4 + px]);
                }
            }
        }
    }
    out
}

fn unpack565(v: u16) -> [u8; 3] {
    let r5 = ((v >> 11) & 0x1f) as u8;
    let g6 = ((v >> 5) & 0x3f) as u8;
    let b5 = (v & 0x1f) as u8;
    [
        (r5 << 3) | (r5 >> 2),
        (g6 << 2) | (g6 >> 4),
        (b5 << 3) | (b5 >> 2),
    ]
}

fn decode_bc1(src: &[u8]) -> [[u8; 4]; 16] {
    let c0 = u16::from_le_bytes([src[0], src[1]]);
    let c1 = u16::from_le_bytes([src[2], src[3]]);
    let idx = u32::from_le_bytes([src[4], src[5], src[6], src[7]]);
    let e0 = unpack565(c0);
    let e1 = unpack565(c1);
    let pal = if c0 > c1 {
        [
            [e0[0], e0[1], e0[2], 255],
            [e1[0], e1[1], e1[2], 255],
            [
                ((2 * e0[0] as u16 + e1[0] as u16 + 1) / 3) as u8,
                ((2 * e0[1] as u16 + e1[1] as u16 + 1) / 3) as u8,
                ((2 * e0[2] as u16 + e1[2] as u16 + 1) / 3) as u8,
                255,
            ],
            [
                ((e0[0] as u16 + 2 * e1[0] as u16 + 1) / 3) as u8,
                ((e0[1] as u16 + 2 * e1[1] as u16 + 1) / 3) as u8,
                ((e0[2] as u16 + 2 * e1[2] as u16 + 1) / 3) as u8,
                255,
            ],
        ]
    } else {
        [
            [e0[0], e0[1], e0[2], 255],
            [e1[0], e1[1], e1[2], 255],
            [
                ((e0[0] as u16 + e1[0] as u16) / 2) as u8,
                ((e0[1] as u16 + e1[1] as u16) / 2) as u8,
                ((e0[2] as u16 + e1[2] as u16) / 2) as u8,
                255,
            ],
            [0, 0, 0, 0],
        ]
    };
    std::array::from_fn(|i| pal[((idx >> (i * 2)) & 3) as usize])
}

fn decode_bc4(src: &[u8]) -> [u8; 16] {
    let (a0, a1) = (src[0], src[1]);
    let mut pal = [0_u8; 8];
    pal[0] = a0;
    pal[1] = a1;
    if a0 > a1 {
        for k in 1..=6 {
            pal[1 + k] = (((7 - k) as u16 * a0 as u16 + k as u16 * a1 as u16 + 3) / 7) as u8;
        }
    } else {
        for k in 1..=4 {
            pal[1 + k] = (((5 - k) as u16 * a0 as u16 + k as u16 * a1 as u16 + 2) / 5) as u8;
        }
        pal[6] = 0;
        pal[7] = 255;
    }
    let mut b = [0_u8; 8];
    b[..6].copy_from_slice(&src[2..8]);
    let bits = u64::from_le_bytes(b);
    std::array::from_fn(|i| pal[((bits >> (i * 3)) & 7) as usize])
}

fn decode_bc7_mode6(src: &[u8]) -> [[u8; 4]; 16] {
    const W: [u16; 16] = [0, 4, 9, 13, 17, 21, 26, 30, 34, 38, 43, 47, 51, 55, 60, 64];
    let bits = u128::from_le_bytes(src.try_into().unwrap());
    let mut pos = 7_u32;
    let mut read = |n: u32| -> u32 {
        let v = ((bits >> pos) & ((1_u128 << n) - 1)) as u32;
        pos += n;
        v
    };
    let mut r0 = [0_u8; 4];
    let mut r1 = [0_u8; 4];
    for ch in 0..4 {
        r0[ch] = read(7) as u8;
        r1[ch] = read(7) as u8;
    }
    let p0 = read(1) as u8;
    let p1 = read(1) as u8;
    let c0: [u8; 4] = std::array::from_fn(|ch| (r0[ch] << 1) | p0);
    let c1: [u8; 4] = std::array::from_fn(|ch| (r1[ch] << 1) | p1);
    std::array::from_fn(|i| {
        let w = W[read(if i == 0 { 3 } else { 4 }) as usize];
        std::array::from_fn(|ch| (((64 - w) * c0[ch] as u16 + w * c1[ch] as u16 + 32) >> 6) as u8)
    })
}

fn decode_astc(data: &[u8], width: u32, height: u32, bw: u32, bh: u32) -> Vec<u8> {
    const W2: [u16; 4] = [0, 21, 43, 64];
    let bx = width.div_ceil(bw) as usize;
    let by = height.div_ceil(bh) as usize;
    let mut out = vec![0_u8; width as usize * height as usize * 4];
    for ty in 0..by {
        for tx in 0..bx {
            let off = (ty * bx + tx) * 16;
            let blk = &data[off..off + 16];
            if blk[0] == 0xFC && (blk[1] & 1) == 1 {
                let c = [blk[9], blk[11], blk[13], blk[15]];
                for py in 0..bh as usize {
                    let dy = ty * bh as usize + py;
                    if dy >= height as usize {
                        continue;
                    }
                    for px in 0..bw as usize {
                        let dx = tx * bw as usize + px;
                        if dx >= width as usize {
                            continue;
                        }
                        let dst = (dy * width as usize + dx) * 4;
                        out[dst..dst + 4].copy_from_slice(&c);
                    }
                }
                continue;
            }
            let bits = u128::from_le_bytes(blk.try_into().unwrap());
            let ep: [u8; 8] = std::array::from_fn(|i| ((bits >> (17 + i * 8)) & 0xff) as u8);
            let e0 = [ep[0], ep[2], ep[4], ep[6]];
            let e1 = [ep[1], ep[3], ep[5], ep[7]];
            let rw = ((bits >> 96) as u32).reverse_bits();
            for py in 0..bh as usize {
                let dy = ty * bh as usize + py;
                if dy >= height as usize {
                    continue;
                }
                let gy = (py * 4 / bh as usize).min(3);
                for px in 0..bw as usize {
                    let dx = tx * bw as usize + px;
                    if dx >= width as usize {
                        continue;
                    }
                    let gx = (px * 4 / bw as usize).min(3);
                    let w = W2[((rw >> ((gy * 4 + gx) * 2)) & 3) as usize];
                    let dst = (dy * width as usize + dx) * 4;
                    for ch in 0..4 {
                        out[dst + ch] =
                            (((64 - w) * e0[ch] as u16 + w * e1[ch] as u16 + 32) >> 6) as u8;
                    }
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packed_orm_requires_both_slots_to_reference_the_same_image() {
        let a = Some(AssetUid([1; 16]));
        let b = Some(AssetUid([2; 16]));
        for (mr, ao, expected) in [
            (None, None, 0),
            (a, None, 4),
            (None, a, 8),
            (a, b, 4 | 8),
            (a, a, 4 | 8 | 512),
        ] {
            let material = MaterialAsset {
                metallic_roughness_texture: mr,
                occlusion_texture: ao,
                ..MaterialAsset::default_pbr()
            };
            assert_eq!(material_flags(&material), expected);
        }
    }

    #[test]
    fn additive_keeps_base_alpha_and_emissive_map_flags() {
        let material = MaterialAsset {
            alpha_mode: AlphaMode::Additive,
            base_color_texture: Some(AssetUid([1; 16])),
            emissive_texture: Some(AssetUid([2; 16])),
            ..MaterialAsset::default_pbr()
        };
        assert_eq!(material_flags(&material), 1 | 16 | 64);
    }
}
